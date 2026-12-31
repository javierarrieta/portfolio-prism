//! Counting, planning, and applying a bundle. All restore SQL lives here.
//!
//! Two rules hold throughout. **A bundle ref is a bundle-local label, never a database
//! id.** It names a row inside one bundle, so validation can refuse two rows that claim
//! the same label; it is never persisted or matched against a stored row. Parent/child
//! links come from the bundle's nesting. The v3 provenance ref is resolved only through
//! the bundle's map to newly allocated portfolio ids, never as a value written to a
//! column. Every database link comes from the freshly allocated id (`RETURNING id`) of
//! the insert that made the row, so restore mints new ids rather than reusing anything
//! the bundle names. **The whole restore is one transaction** — a bundle that fails
//! anywhere writes nothing.
//!
//! [`plan_for`] is the read half: it is what the user is shown before a restore is
//! allowed, so its numbers are the promise [`apply`] has to keep. [`apply`] is the
//! write half, and it keeps that promise inside a single `SERIALIZABLE` transaction —
//! every insert and every delete commits together or not at all.

use crate::backup::export::{DbFailure, classify};
use crate::backup::{BackupConfig, Bundle, label_fan_out};
use crate::db::DbPool;
use crate::services::identity::normalise_mic;
use serde::Serialize;

/// What to do with what the caller already owns. Merge is deliberately absent:
/// "which transaction is a duplicate?" has no clean answer, and a wrong guess
/// silently corrupts a tax ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Copy,
    Replace,
}

impl Mode {
    /// `None` for anything other than exactly `copy` or `replace`, so an
    /// unrecognised mode is a `422` rather than a default.
    pub fn from_query(raw: Option<&str>) -> Option<Mode> {
        match raw.map(str::trim) {
            Some("copy") => Some(Mode::Copy),
            Some("replace") => Some(Mode::Replace),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Mode::Copy => "copy",
            Mode::Replace => "replace",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct Counts {
    pub portfolios: usize,
    pub assets: usize,
    pub transactions: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    pub schema_version: i64,
    pub mode: String,
    /// What the caller owns today, in the same shape as `insert` so one component
    /// renders both. Was a bare `Counts`.
    pub delete: super::detail::PlanSide,
    /// What the bundle holds.
    pub insert: super::detail::PlanSide,
    pub prices: usize,
    pub warnings: Vec<String>,
}

/// The plan the user must see before restoring. Reads only; writes nothing.
pub async fn plan_for(
    pool: &DbPool,
    user_id: i64,
    bundle: &Bundle,
    mode: Mode,
) -> Result<Plan, DbFailure> {
    // One clock reading for both sides, so a preview that straddles midnight cannot
    // call the same transaction future-dated on one side and not on the other.
    let today = chrono::Utc::now().date_naive();
    let insert = super::detail::detail_from_bundle(bundle, today);
    let delete = match mode {
        Mode::Copy => super::detail::PlanSide::empty(),
        Mode::Replace => super::detail::owned_detail(pool, user_id, today).await?,
    };

    let mut warnings = Vec::new();
    if mode == Mode::Replace && delete.counts.portfolios > 0 {
        warnings.push(format!(
            "replace will delete all {} portfolio(s) you own, including any not in this bundle",
            delete.counts.portfolios
        ));
    }
    if mode == Mode::Replace && delete.counts.assets > 0 {
        // `Counts` has three fields because those are the three tables a bundle has
        // rows in. `replace` clears a fourth that a bundle says nothing about:
        // `split_sync` throttle rows, which carry an `asset_id` with no foreign key,
        // so they go explicitly (`apply`) rather than being stranded as orphans.
        // Named here because a plan that under-reports what it is about to delete is
        // the one thing a preview must not do. Gated on owning assets at all, so a
        // caller with nothing to clear is not told about rows they have none of.
        warnings
            .push("replace also clears the split-sync throttle rows for your assets".to_string());
        // And a table the counts cannot see at all: `asset_prices` hangs off the asset
        // with `ON DELETE CASCADE`, so the same `DELETE FROM assets` takes every cached
        // close the caller owned — and only what this bundle carries is written back.
        // The common bundle carries none (export omits `prices[]` unless it is asked
        // for), so a `replace` can empty every chart the caller has, silently, which is
        // the under-report this list exists to prevent. Same gate as the throttle rows:
        // no assets, no closes to lose.
        warnings.push(
            "replace also deletes every cached close for the assets you own; only the \
             closes this bundle carries are written back"
                .to_string(),
        );
        // And the resolution cache: `asset_pricing_identity` cascades from `assets` too.
        // Nothing in the bundle carries it, so every restored asset is priced by its label
        // until `--reresolve-identity` runs — which for a foreign listing can mean a
        // different instrument or no price at all. The plan is the only place a user can
        // learn that before approving the restore.
        warnings.push(
            "replace also deletes the resolved provider symbol for each of your assets; \
             restored assets are priced by their label until they are re-resolved"
                .to_string(),
        );
    }
    if !bundle.prices.is_empty() {
        // What `apply` does with the section, in the user's terms: a `prices[]` row names
        // a label, and the row lands on every asset of theirs holding that label. It used
        // to say the opposite — "shared market data, not your data" — which was true of
        // the shared table and is false of per-asset closes.
        warnings.push(
            "this bundle carries price history: each close is written to every restored \
             asset holding its label"
                .into(),
        );
        // Two rows for one `(label, date)` with different closes: `apply` inserts the
        // first and `ON CONFLICT DO NOTHING` silently drops the rest. That is the one case
        // where a bundle can carry a close the restore does not write, and a hand-authored
        // or hand-edited file is where it happens.
        let mut seen: std::collections::HashMap<(String, String), &str> =
            std::collections::HashMap::new();
        let mut conflicting = 0usize;
        for price in &bundle.prices {
            let key = (price.symbol.to_uppercase(), price.date.clone());
            match seen.entry(key) {
                std::collections::hash_map::Entry::Occupied(existing) => {
                    if *existing.get() != price.close_price.as_str() {
                        conflicting += 1;
                    }
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(price.close_price.as_str());
                }
            }
        }
        if conflicting > 0 {
            warnings.push(format!(
                "{conflicting} price row(s) repeat a label and date with a different close; \
                 the restore writes the first and drops the rest"
            ));
        }
        // A close whose label no asset in the bundle holds is dropped rather than
        // written, and the plan's `prices` counts the file's rows, so without this the
        // number would promise rows the restore will not write.
        let held = label_fan_out(bundle);
        let dropped = bundle
            .prices
            .iter()
            .filter(|p| !held.contains_key(&p.symbol.to_uppercase()))
            .count();
        if dropped > 0 {
            warnings.push(format!(
                "{dropped} price row(s) name a symbol no restored asset holds, so each is \
                 dropped rather than written"
            ));
        }
    }

    Ok(Plan {
        schema_version: bundle.schema_version,
        mode: mode.as_str().to_string(),
        delete,
        insert,
        prices: bundle.prices.len(),
        warnings,
    })
}

/// What a restore wrote, and what it cost the caller in new ids.
#[derive(Debug, Clone, Serialize)]
pub struct RestoreOutcome {
    pub inserted: Counts,
    /// Rows the `replace` deletes actually removed, from `rows_affected`, not from
    /// the plan. A plan describes a moment and the database may have moved.
    pub deleted: Counts,
    /// The database ids the restore allocated, in bundle order. Returned so the UI
    /// can link straight to what appeared — and as proof that the ids are new.
    pub portfolio_ids: Vec<i64>,
    /// `asset_prices` rows written, which is not `bundle.prices.len()`: one bundle
    /// price fans out to every restored asset holding that label, and a label none of
    /// them holds writes nothing at all.
    pub prices_inserted: usize,
}

/// Why a restore stopped after validation passed.
#[derive(Debug)]
pub enum ApplyError {
    /// `apply_prices` was asked for while the server flag is off. A `422`, never a
    /// silently ignored request.
    PricesDisabled,
    Db(DbFailure),
}

impl ApplyError {
    pub fn status(&self) -> rocket::http::Status {
        match self {
            ApplyError::PricesDisabled => rocket::http::Status::UnprocessableEntity,
            ApplyError::Db(d) => d.status(),
        }
    }
}

/// So every database statement in [`apply`] can end in `.map_err(classify)?` rather
/// than re-wrapping by hand: a `DbFailure` is one of this enum's variants, and the
/// conversion has exactly one possible shape.
impl From<DbFailure> for ApplyError {
    fn from(d: DbFailure) -> Self {
        ApplyError::Db(d)
    }
}

/// Apply a bundle.
///
/// **One `SERIALIZABLE` transaction**: every insert and, for `replace`, every delete
/// happens inside it, so a bundle that fails on row 201 leaves the database exactly as
/// it was. Partial application is not a state this feature can produce.
///
/// `SERIALIZABLE` and not the server default, and that is load-bearing: `replace` reads
/// the caller's rows to delete them, and under READ COMMITTED two restores for the same
/// caller interleave. Measured at the server default, the loser either finishes anyway
/// — the caller silently ends up with both restores' rows — or its `DELETE FROM assets`
/// runs against a set the winner already replaced and fails `23503` on
/// `transactions_asset_id_fkey`, which is a `500` for a race the caller cannot see.
/// Neither is a defensible answer to "two people pressed restore". At `SERIALIZABLE` the
/// loser instead aborts with `40001`, which `classify` answers as a retryable `503` with
/// `Retry-After`. `tests/restore_concurrency_test.rs` proves both halves, including the
/// mutation that shows the default isolation level fails there.
///
/// The server does **not** retry the aborted transaction (spec §5.4): the caller is told
/// when to come back instead, which is the contract #64 shipped. Predicate locking is
/// the cost, paid by every restore and not only concurrent ones; see the measurement in
/// the Task 7 report.
///
/// Validation belongs to the caller and the route does it: `parse_and_validate` is
/// the only path to this function over HTTP, and it refuses an unsupported version,
/// a duplicate ref, a non-decimal amount and an out-of-range date before a
/// transaction is opened. `apply` does not re-validate — but it does not trust
/// either. Every statement is parameterised, every parent id comes from the
/// `RETURNING id` of the insert that made it, and a value that still cannot be
/// written fails the whole transaction rather than writing half a bundle.
pub async fn apply(
    pool: &DbPool,
    user_id: i64,
    bundle: &Bundle,
    mode: Mode,
    apply_prices: bool,
    cfg: &BackupConfig,
) -> Result<RestoreOutcome, ApplyError> {
    // Checked before anything else, and only when there is a price section to write:
    // asking for prices the server forbids is a refusal, never a silent ignore, but a
    // bundle with no prices asks for nothing the flag could forbid.
    if !bundle.prices.is_empty() && apply_prices && !cfg.allow_price_restore {
        return Err(ApplyError::PricesDisabled);
    }

    // The spec's "restore logs the version it read". By the time a bundle reaches this
    // function `parse_and_validate` has already upgraded it, so this names the shape
    // being applied rather than the bytes that arrived: a `v1` upload prints `3`.
    // The upgrade itself is `backup::upgrade_to_current`; nothing in this module moves
    // a field between versions. `eprintln!` is this codebase's logging: there is no
    // logging macro to reach for (`access.rs`, `export.rs` and `auth/` all warn the
    // same way).
    eprintln!(
        "INFO: backup: restoring schema_version {} in {} mode ({} portfolio(s), {} price row(s))",
        bundle.schema_version,
        mode.as_str(),
        bundle.portfolios.len(),
        bundle.prices.len(),
    );

    // `SERIALIZABLE`, not the server default — see the module-level note on [`apply`].
    // `begin_with` sends the statement verbatim, so the isolation level is stated where
    // it takes effect rather than in a `SET` that a later `pool.begin()` could undo.
    let mut tx = pool
        .begin_with("BEGIN ISOLATION LEVEL SERIALIZABLE")
        .await
        .map_err(classify)?;

    let mut deleted = Counts::default();

    if mode == Mode::Replace {
        // Reverse dependency order, scoped by `owner_id` and by nothing else: no
        // caller-supplied id is involved, so no bundle value can widen the delete.
        //
        // The three counted deletes below report `rows_affected` from inside this
        // transaction, because that is the only moment that matches the deletes: a
        // count re-queried after `commit` would describe a database another writer
        // may have moved on, and reporting the plan's numbers would describe the
        // preview rather than the restore.
        //
        // `split_sync` goes first, and now for the same reason as everything else:
        // `split_sync.asset_id` is `REFERENCES assets(id)` in `0001_init.sql`, so
        // under Postgres an asset cannot be deleted while its throttle row exists.
        // (Under SQLite this row had no foreign key at all and the explicit delete was
        // the only thing keeping it from being stranded forever; the constraint
        // arrived with the schema rewrite and the ordering stayed necessary.)
        //
        // So this whole block is children before parents, and it has to be: the schema
        // has eight foreign keys — `portfolios.owner_id` to `users`,
        // `assets.portfolio_id` to `portfolios`, `transactions.asset_id` to `assets`,
        // `split_sync.asset_id` to `assets`, `asset_pricing_identity.asset_id` to
        // `assets`, `asset_prices.asset_id` to `assets`, and the two that hang off
        // `asset_pricing_identity`'s own key — and the two on `assets` declare
        // `ON DELETE CASCADE`, so they are taken by the `DELETE FROM assets` below
        // rather than deleted here.
        //
        // `asset_prices` and `asset_pricing_identity` are the two children that are not
        // listed, and that is not an oversight: both declare
        // `asset_id BIGINT REFERENCES assets(id) ON DELETE CASCADE` (`0007` and `0008`),
        // so the `DELETE FROM assets` below takes the caller's closes and their resolution
        // cache with it. The price inserts run after it, which is why the restored assets
        // get their own history and the old one is gone rather than merged.
        //
        // Uncounted on purpose: `Counts` counts the three tables a bundle has rows in,
        // and `split_sync` and `asset_pricing_identity` are state no bundle describes, so
        // there is no field for their numbers to go in. The plan already warns that both
        // are cleared (`plan_for`), which is where the user learns about it.
        sqlx::query!(
            "DELETE FROM split_sync WHERE asset_id IN \
             (SELECT id FROM assets WHERE portfolio_id IN \
              (SELECT id FROM portfolios WHERE owner_id = $1))",
            user_id
        )
        .execute(&mut *tx)
        .await
        .map_err(classify)?;

        // Delete transactions before portfolios: the provenance FK is ON DELETE
        // RESTRICT, so clearing it first is what makes a valid replace succeed.
        let txns = sqlx::query!(
            "DELETE FROM transactions WHERE asset_id IN \
             (SELECT id FROM assets WHERE portfolio_id IN \
              (SELECT id FROM portfolios WHERE owner_id = $1))",
            user_id
        )
        .execute(&mut *tx)
        .await
        .map_err(classify)?;

        let assets = sqlx::query!(
            "DELETE FROM assets WHERE portfolio_id IN \
             (SELECT id FROM portfolios WHERE owner_id = $1)",
            user_id
        )
        .execute(&mut *tx)
        .await
        .map_err(classify)?;

        let ports = sqlx::query!("DELETE FROM portfolios WHERE owner_id = $1", user_id)
            .execute(&mut *tx)
            .await
            .map_err(classify)?;

        deleted = Counts {
            portfolios: ports.rows_affected() as usize,
            assets: assets.rows_affected() as usize,
            transactions: txns.rows_affected() as usize,
        };
    }

    let mut portfolio_ids = Vec::with_capacity(bundle.portfolios.len());
    let mut portfolio_map = std::collections::HashMap::with_capacity(bundle.portfolios.len());
    let mut inserted = Counts::default();

    for p in &bundle.portfolios {
        // `RETURNING id` is the house pattern (see `create_portfolio`) and is one
        // of the few constructs SQLite and Postgres already agree on.
        let new_portfolio: i64 = sqlx::query_scalar!(
            "INSERT INTO portfolios (name, description, currency, base_currency, owner_id) \
             VALUES ($1, $2, $3, $4, $5) RETURNING id",
            &p.name,
            p.description.as_deref(),
            &p.currency,
            &p.base_currency,
            user_id
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(classify)?;
        // The id the database allocated, handed straight through. It used to be
        // narrowed to `i32` here because the response type was `i32`; both are
        // `i64` now, so a restore of a portfolio whose id passed `i32::MAX` names
        // the row it actually wrote.
        portfolio_ids.push(new_portfolio);
        portfolio_map.insert(p.bundle_ref.clone(), new_portfolio);
        inserted.portfolios += 1;
    }

    for p in &bundle.portfolios {
        let new_portfolio = *portfolio_map.get(&p.bundle_ref).expect("inserted above");
        for a in &p.assets {
            // Normalised through the write path's own MIC rule, because this function
            // does not trust its caller: `collect` refuses a non-uppercase MIC over
            // HTTP, but `apply` is public and a hand-edited value that reached this
            // insert must not surface as a `500` from the `assets.exchange` CHECK.
            // A value that cannot be normalised cannot be written either, so it
            // abandons the transaction the way an unparseable date does.
            let exchange = match a.exchange.as_deref().map(normalise_mic) {
                None => None,
                Some(Ok(mic)) => mic,
                Some(Err(_)) => return Err(ApplyError::Db(DbFailure::Other)),
            };
            let new_asset: i64 = sqlx::query_scalar!(
                "INSERT INTO assets (portfolio_id, symbol, name, asset_type, sector, currency, isin, exchange) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id",
                new_portfolio,
                &a.symbol,
                &a.name,
                &a.asset_type,
                a.sector.as_deref(),
                &a.currency,
                // Upper-cased, because `create_asset` upper-cases (`transactions.rs:78`)
                // and a hand-authored bundle must not be able to store a spelling the
                // ordinary write path never produces: a lowercase ISIN would sail past the
                // uniqueness check at `transactions.rs:50-56` and store a second row for
                // one security. Validation already proved it is a valid ISIN, and
                // `is_valid_isin` upper-cases internally, so this only normalises what is
                // stored.
                a.isin.as_ref().map(|isin| isin.to_uppercase()),
                exchange.as_deref()
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(classify)?;
            inserted.assets += 1;

            for t in &a.transactions {
                // Validation already proved this parses; parsing again here is what
                // keeps a caller that skipped validation from writing a row the
                // ordinary write path would refuse. It cannot half-write: the `?`
                // abandons the transaction, and the rollback takes every row above.
                let when = chrono::DateTime::parse_from_rfc3339(&t.date)
                    .map(|d| d.with_timezone(&chrono::Utc))
                    .map_err(|_| ApplyError::Db(DbFailure::Other))?;
                // A SPLIT carries no fee: the ordinary write path stores zero for one
                // whatever the caller sent (`transactions.rs:215`) and the tax engine
                // never reads a SPLIT's fee (`tax_engine.rs:775-789`). Normalised here
                // rather than refused in `collect`, because refusing it would reject a
                // bundle the write path accepts — the mirror-image of the rule the SPLIT
                // quantity/price check exists to enforce.
                let fee = if t.r#type == "SPLIT" {
                    "0"
                } else {
                    t.fee.as_str()
                };
                let provenance_portfolio_id = *portfolio_map
                    .get(&t.provenance_portfolio_ref)
                    .ok_or(ApplyError::Db(DbFailure::Other))?;
                sqlx::query!(
                    "INSERT INTO transactions
                         (asset_id, type, quantity, price, fee, date, provenance_portfolio_id)
                     VALUES ($1, $2, $3, $4, $5, $6, $7)",
                    new_asset,
                    &t.r#type,
                    &t.quantity,
                    &t.price,
                    fee,
                    when,
                    provenance_portfolio_id
                )
                .execute(&mut *tx)
                .await
                .map_err(classify)?;
                inserted.transactions += 1;
            }
        }
    }

    let mut prices_inserted = 0usize;
    if apply_prices && cfg.allow_price_restore {
        for price in &bundle.prices {
            let day = chrono::NaiveDate::parse_from_str(&price.date, "%Y-%m-%d")
                .map_err(|_| ApplyError::Db(DbFailure::Other))?;
            // One bundle row, every restored asset that holds the label. `prices[]` has
            // no way to say which asset a close is for, so the assets in this restore
            // whose label matches are the ones whose history it can be — and a symbol
            // none of them holds writes nothing, where the shared table would have
            // taken a row no asset claimed.
            //
            // DO NOTHING, not DO UPDATE: a bundle fills gaps and cannot overwrite what
            // is already cached. The `PRIMARY KEY (asset_id, date)` backs this, and the
            // restored assets are fresh rows, so in practice the only collision it can
            // absorb is a bundle carrying the same `(label, date)` twice.
            let res = sqlx::query!(
                "INSERT INTO asset_prices (asset_id, date, close_price) \
                 SELECT a.id, $2, $3 FROM assets a \
                  WHERE upper(a.symbol) = upper($1) AND a.portfolio_id = ANY($4) \
                 ON CONFLICT (asset_id, date) DO NOTHING",
                &price.symbol,
                day,
                &price.close_price,
                &portfolio_ids[..]
            )
            .execute(&mut *tx)
            .await
            .map_err(classify)?;
            // Asset rows, not bundle rows: one price fans out to every restored asset
            // holding the label, and this is what the caller is told was written.
            prices_inserted += res.rows_affected() as usize;
        }
    }

    tx.commit().await.map_err(classify)?;

    Ok(RestoreOutcome {
        inserted,
        deleted,
        portfolio_ids,
        prices_inserted,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::detail::detail_from_bundle;
    use crate::backup::{
        BundleAsset, BundlePortfolio, BundleTransaction, CURRENT_SCHEMA_VERSION, FORMAT_TAG,
        row_count,
    };

    #[test]
    fn only_the_two_modes_parse_and_nothing_else_does() {
        // Including `None`: there is no default mode, so a request that named none
        // gets a 422 rather than the mode this build happens to prefer.
        assert_eq!(Mode::from_query(Some("copy")), Some(Mode::Copy));
        assert_eq!(Mode::from_query(Some("replace")), Some(Mode::Replace));
        assert_eq!(Mode::from_query(Some(" copy ")), Some(Mode::Copy));
        for raw in ["", " ", "merge", "COPY", "Replace", "copying"] {
            assert_eq!(Mode::from_query(Some(raw)), None, "{raw:?}");
        }
        assert_eq!(Mode::from_query(None), None);
        assert_eq!(Mode::Copy.as_str(), "copy");
        assert_eq!(Mode::Replace.as_str(), "replace");
    }

    /// One portfolio, two assets, one transaction on the first of them.
    fn bundle() -> Bundle {
        let tx = BundleTransaction {
            r#type: "BUY".into(),
            quantity: "1".into(),
            price: "1".into(),
            fee: "0".into(),
            date: "2024-01-01T00:00:00Z".into(),
            provenance_portfolio_ref: "p1".into(),
        };
        Bundle {
            format: FORMAT_TAG.to_string(),
            schema_version: CURRENT_SCHEMA_VERSION,
            created_at: "2026-11-13T00:00:00Z".to_string(),
            portfolios: vec![BundlePortfolio {
                bundle_ref: "p1".into(),
                name: "P".into(),
                description: None,
                currency: "USD".into(),
                base_currency: "USD".into(),
                assets: vec![
                    BundleAsset {
                        bundle_ref: "a1".into(),
                        symbol: "S".into(),
                        name: "S".into(),
                        asset_type: "STOCK".into(),
                        sector: None,
                        currency: "USD".into(),
                        isin: None,
                        exchange: None,
                        transactions: vec![tx],
                    },
                    BundleAsset {
                        bundle_ref: "a2".into(),
                        symbol: "T".into(),
                        name: "T".into(),
                        asset_type: "STOCK".into(),
                        sector: None,
                        currency: "USD".into(),
                        isin: None,
                        exchange: None,
                        transactions: vec![],
                    },
                ],
            }],
            prices: vec![],
        }
    }

    /// The agreement test runs against `detail_from_bundle`, not against a private
    /// counting helper, because `detail_from_bundle` is the only producer of
    /// `plan.insert` — it is the function that makes the promise, so it is the function
    /// the promise has to be checked on. Counting the bundle somewhere else and testing
    /// that copy instead would leave the shipped numbers unpinned.
    #[test]
    fn detail_from_bundle_counts_every_level_of_the_bundle() {
        // The same three levels `row_count` walks on the way in. If the two ever
        // disagree, the plan promises a different number of rows than validation
        // counted, and the user is shown one file and told about another.
        let bundle = bundle();
        // A fixed day, so the counts cannot drift with the clock. Counts do not read
        // `today` — only the flags do — but the producer takes it, so the test does.
        let today = chrono::NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let c = detail_from_bundle(&bundle, today).counts;
        assert_eq!((c.portfolios, c.assets, c.transactions), (1, 2, 1));
        assert_eq!(
            row_count(&bundle),
            c.portfolios + c.assets + c.transactions,
            "row_count counts a portfolio row for each portfolio; these counts must agree \
             (on a bundle with no price section — the ceiling also counts price rows, which \
             belong to none of the three tables counted here)"
        );
    }
}
