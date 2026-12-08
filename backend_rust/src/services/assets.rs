use sqlx::PgConnection;

use crate::api_routes::lookup::is_valid_isin;
use crate::models::Asset;
use crate::schemas::AssetCreate;
use crate::services::currency_service::CurrencyService;
use crate::services::error::WriteError;
use crate::services::identity::normalise_mic;

/// A resolution the caller obtained *before* it acquired the connection.
///
/// Resolving here rather than inside would mean an HTTP call held across a transaction, on a
/// pool of five, behind a staged-apply lock — see `agent::staging::apply_with_resolver`.
pub struct Resolution {
    pub provider: String,
    pub provider_symbol: String,
    pub source: &'static str,
}

/// Insert one asset row and return it, resolving nothing.
///
/// [`insert_with_identity`] with no identity to store: the shape most callers want, and
/// the one that keeps their signatures from having to say "and nothing was resolved".
pub async fn insert(
    conn: &mut PgConnection,
    portfolio_id: i64,
    create: &AssetCreate,
) -> Result<Asset, WriteError> {
    insert_with_identity(conn, portfolio_id, create, None).await
}

/// Insert one asset row, the identity row that makes it priceable, and return it.
///
/// `identity` is written in the same transaction as the row it belongs to. The two are one
/// fact: an asset stored without the symbol its provider knows it under is priced by
/// whatever label the statement carried, and a commit that separated the writes would make
/// that state reachable without anything having failed.
///
/// The rules below are shared with [`insert`].
///
/// The companion to [`crate::services::transactions::insert`], and the reason the
/// two exist together: a staged batch can create an asset and the transactions
/// that reference it in the same database transaction, which is only possible if
/// both writes go through a function that accepts a caller-supplied connection.
///
/// Authorization stays with the caller, as it does for transactions — the handler
/// has already proved the portfolio is writable through `access.rs`. The
/// pre-existing guarantee that a nonexistent `portfolio_id` cannot gain an asset
/// comes from that `require()` in the handler, not from anything here; a caller
/// that skips it would insert a dangling row, and no constraint would stop it.
///
/// Symbol and ISIN are uppercased here rather than in the handler so that every
/// caller stores the same canonical form. The uniqueness checks are per-portfolio.
///
/// **Symbol uniqueness is constrained; ISIN uniqueness is not.**
///
/// Migration `0006_asset_symbol_unique.sql` added `uq_assets_portfolio_symbol`, unique on
/// `(portfolio_id, upper(symbol))`, so the `SELECT`-then-`INSERT` below is now a friendly
/// answer in front of a real constraint rather than the whole rule. Two callers racing here
/// still both pass the `SELECT`, but exactly one `INSERT` lands and the other gets a database
/// error — which is the correct outcome and the reason the index exists.
///
/// `isin` has the same shape and no unique index: the check below is a `SELECT`-then-`INSERT`
/// with a window, and two concurrent writers can each store a row for one ISIN in one portfolio.
/// It is left that way on purpose rather than by omission — closing it needs the same
/// audit-first migration, and the audit script reports existing ISIN collisions so the
/// decision is made with the data in view. Do not read the symbol index as covering it.
/// `0007`'s `assets_portfolio_isin` is not unique and closes nothing; it serves the lookup.
///
/// The ISIN rule itself — including why an unknown venue on either side of the comparison is
/// a refusal rather than a pass — is `ensure_isin_free`, which the venue edit
/// (`api_routes::transactions::update_asset`) runs with the same predicate so the two write
/// paths cannot drift into two different rules.
///
/// A note for whoever adds the ISIN one: do not normalize symbols in a migration to make the
/// data match a constraint. `historical_prices` was keyed by the symbol string, not by
/// `asset_id`, so rewriting an asset's symbol silently detached its price history; closes hang
/// off the asset id now, but step (2) of `0006` says all this at length, and the fix there was
/// to change the lookup, not the rows.
pub async fn insert_with_identity(
    conn: &mut PgConnection,
    portfolio_id: i64,
    create: &AssetCreate,
    identity: Option<&Resolution>,
) -> Result<Asset, WriteError> {
    let symbol = create.symbol.to_uppercase();

    // Uppercase here for the same reason `symbol` and `isin` are: every caller stores the
    // same canonical form, and the column's CHECK only enforces that it *is* uppercase —
    // a lowercase MIC reaching it is a raw 23514, which maps to a 500.
    let exchange = normalise_mic(&create.exchange).map_err(|_| WriteError::MicInvalid)?;

    let existing = sqlx::query_as!(
        Asset,
        // `upper(symbol)`, not `symbol`. Migration 0006 puts the uniqueness constraint on
        // `(portfolio_id, upper(symbol))`, and this check has to agree with the constraint it
        // is standing in front of: comparing the bare column would miss a row stored as `aapl`
        // — by restore, by hand, or by an older build — let the insert through, and the insert
        // would then fail on the index as a raw database error instead of returning
        // `SymbolExists`. The bind is already upper-cased above, and the index leads with
        // `portfolio_id`, so this is the shape the index serves.
        "SELECT * FROM assets WHERE portfolio_id = $1 AND upper(symbol) = $2",
        portfolio_id,
        &symbol
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(|_| WriteError::Database)?;

    if existing.is_some() {
        return Err(WriteError::SymbolExists);
    }

    let isin = if create.isin.is_empty() {
        None
    } else {
        let isin_upper = create.isin.to_uppercase();
        if !is_valid_isin(&isin_upper) {
            return Err(WriteError::IsinInvalid);
        }
        ensure_isin_free(&mut *conn, portfolio_id, &isin_upper, exchange.as_deref(), None).await?;
        Some(isin_upper)
    };

    let resolved_currency = if create.currency.is_empty() {
        CurrencyService::detect_currency(&symbol)
    } else {
        create.currency.clone()
    };

    let asset = sqlx::query_as!(
        Asset,
        "INSERT INTO assets (portfolio_id, symbol, name, asset_type, sector, currency, isin, exchange)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING *",
        portfolio_id,
        &symbol,
        &create.name,
        create.asset_type.to_uppercase(),
        create.sector.as_deref(),
        &resolved_currency,
        isin.as_deref(),
        exchange.as_deref()
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(|_| WriteError::Database)?;

    if let Some(identity) = identity {
        upsert_identity(conn, asset.id, identity).await?;
    }

    Ok(asset)
}

/// Refuse a write whose ISIN another asset in this portfolio already carries.
///
/// The rule is on `(isin, exchange)`, not on `isin` alone: one ISIN is legitimately two assets
/// when it trades at two venues. The predicate is deliberately **not** `exchange IS NOT
/// DISTINCT FROM $4`. That comparison treats an unknown venue as a venue of its own, so an
/// asset stored with `XETR` and a second write with no venue would not match — and a staged
/// import carries no MIC, so re-importing a fund already held at Xetra would have written a
/// second asset for it and split the cost basis. A wrong venue is cheaper than a split lot:
/// only two *known* and different venues may coexist, and an unknown venue on either side is
/// refused as a duplicate. Two venue-less rows for one ISIN are therefore refused too, which
/// `IS NOT DISTINCT FROM` would have allowed.
///
/// `exclude_asset_id` is `Some(asset_id)` for an edit that re-states the ISIN its own row
/// already carries — that is not a collision with itself — and `None` for an insert, where
/// every row in the portfolio is somebody else's.
///
/// Generic over the executor because it runs in two places: inside the caller's transaction on
/// the insert path, and on the pool from the venue edit, where it must answer *before* a write
/// so a refusal is a no-op. Either way it is a `SELECT`-then-write with a window, because
/// `assets.isin` carries no unique index — see the note in [`insert_with_identity`].
pub(crate) async fn ensure_isin_free<'e, Ex>(
    ex: Ex,
    portfolio_id: i64,
    isin: &str,
    exchange: Option<&str>,
    exclude_asset_id: Option<i64>,
) -> Result<(), WriteError>
where
    Ex: sqlx::Executor<'e, Database = sqlx::Postgres>,
{
    // `assets.id` is BIGINT; reading it as `i32` is a runtime mismatched-types error under
    // sqlx-postgres, not a compile error. The value is only tested for presence, but the row
    // still has to decode.
    //
    // The `::text` and `::bigint` casts are not decoration: `$4 IS NOT NULL` gives Postgres
    // nothing to infer a type from, so the bare form fails to prepare with "could not determine
    // data type of parameter $4" before the query ever runs.
    let taken: Option<i64> = sqlx::query_scalar!(
        "SELECT id FROM assets
         WHERE portfolio_id = $1 AND isin = $2
           AND ($3::bigint IS NULL OR id <> $3)
           AND NOT ($4::text IS NOT NULL AND exchange IS NOT NULL AND exchange <> $4)",
        portfolio_id,
        isin,
        exclude_asset_id,
        exchange
    )
    .fetch_optional(ex)
    .await
    .map_err(|_| WriteError::Database)?;
    if taken.is_some() {
        return Err(WriteError::IsinExists);
    }
    Ok(())
}

/// The identity row that makes this asset priceable, written in the caller's transaction.
///
/// `ON CONFLICT ... DO UPDATE` rather than a plain insert so that a re-resolve is an update:
/// `(asset_id, provider)` is the primary key, and a second write for the same asset and
/// provider replaces the answer instead of erroring. `resolved_at` is refreshed to today on
/// that path — it means "when this symbol was last known to be right", which is what a later
/// re-resolution check reads.
///
/// `pub(crate)` because [`crate::repair::reresolve_identity`] writes through the same
/// statement: the operator's repair command and the write path must store an identity the
/// same way, and a second copy of this SQL is how the two would drift. It is also what makes
/// the conflict arm above reachable at all — until the repair command existed, every caller
/// wrote an identity for an asset it had created in the same transaction, so nothing ever
/// wrote one twice. `repair`'s unit tests pin the update path.
pub(crate) async fn upsert_identity(
    conn: &mut PgConnection,
    asset_id: i64,
    identity: &Resolution,
) -> Result<(), WriteError> {
    upsert_identity_sql(conn, asset_id, identity, false).await
}

/// The repair command's write: the same statement, but a `source='human'` row is never
/// replaced. The command excludes human rows when it *reads* its candidates, and that
/// check is only true at read time — this run holds no lock across the provider calls, so
/// a user can choose a venue for one of its rows while it is running. The veto has to be a
/// property of the write for that window not to exist.
pub(crate) async fn upsert_derived_identity(
    conn: &mut PgConnection,
    asset_id: i64,
    identity: &Resolution,
) -> Result<(), WriteError> {
    upsert_identity_sql(conn, asset_id, identity, true).await
}

async fn upsert_identity_sql(
    conn: &mut PgConnection,
    asset_id: i64,
    identity: &Resolution,
    respect_human: bool,
) -> Result<(), WriteError> {
    sqlx::query(
        "INSERT INTO asset_pricing_identity (asset_id, provider, provider_symbol, source)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (asset_id, provider) DO UPDATE
           SET provider_symbol = EXCLUDED.provider_symbol,
               source = EXCLUDED.source,
               resolved_at = now()::date
         WHERE NOT $5
            OR asset_pricing_identity.source <> 'human'
            OR EXCLUDED.source = 'human'",
    )
    .bind(asset_id)
    .bind(&identity.provider)
    .bind(&identity.provider_symbol)
    .bind(identity.source)
    .bind(respect_human)
    .execute(&mut *conn)
    .await
    .map_err(|_| WriteError::Database)?;
    Ok(())
}

/// Delete the closes stored for an asset.
///
/// Called whenever the symbol the reads will use changes — a new `provider_symbol`, or a
/// pair that could not be resolved at all. `asset_prices` is keyed by `asset_id`, so the
/// rows fetched under the old spelling survive an identity edit and would be served as the
/// new instrument's history; for a closed historical window that is permanent, because the
/// freshness rule sees the old rows covering the requested `to`. Deleting is the only
/// invalidation the schema has, and a refetch is cheaper than a wrong tax statement.
pub(crate) async fn clear_prices(
    conn: &mut PgConnection,
    asset_id: i64,
) -> Result<(), WriteError> {
    sqlx::query("DELETE FROM asset_prices WHERE asset_id = $1")
        .bind(asset_id)
        .execute(&mut *conn)
        .await
        .map_err(|_| WriteError::Database)?;
    Ok(())
}

/// Delete an asset's resolutions. Used when the asset's `(isin, exchange)` pair changed and
/// the provider could not resolve the new one: keeping the old row would describe a
/// different instrument, and `known_identities` would then serve it to every tenant for the
/// new pair.
pub(crate) async fn clear_identity(
    conn: &mut PgConnection,
    asset_id: i64,
) -> Result<(), WriteError> {
    sqlx::query("DELETE FROM asset_pricing_identity WHERE asset_id = $1")
        .bind(asset_id)
        .execute(&mut *conn)
        .await
        .map_err(|_| WriteError::Database)?;
    Ok(())
}
