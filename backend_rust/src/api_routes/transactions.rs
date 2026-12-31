use rocket::{
    State,
    data::{self, Data, FromData, Limits},
    http::Status,
    outcome::Outcome,
    request::Request,
    serde::json::Json,
};
use crate::api_routes::lookup::is_valid_isin;
use crate::db::DbPool;
use crate::models::{Asset, Transaction};
use crate::schemas::{ApiError, AssetCreate, AssetDeleteConfirm, AssetOut, AssetUpdate, TransactionCreate, TransactionOut};
use crate::services::currency_service::CurrencyService;
use crate::services::error::WriteError;
use crate::services::identity::{normalise_mic, priceability, IdentityResolver, Priceability};
use crate::access::{require, require_asset, require_asset_in, require_transaction, Access};
use crate::auth::guard::AuthedUser;

#[utoipa::path(
    post,
    path = "/api/portfolios/<portfolio_id>/assets",
    responses(
        (status = 201, description = "Asset created", body = AssetOut),
        (status = 400, description = "Asset already exists"),
        (status = 404, description = "Portfolio not found")
    )
)]
#[post("/portfolios/<portfolio_id>/assets", data = "<asset>")]
pub async fn create_asset(
    user: AuthedUser,
    portfolio_id: i64,
    pool: &State<DbPool>,
    currency_service: &State<std::sync::Arc<CurrencyService>>,
    resolver: &State<std::sync::Arc<dyn IdentityResolver>>,
    budget: &State<std::sync::Arc<crate::rate_limit::RequestBudget>>,
    asset: Json<AssetCreate>
) -> Result<Json<AssetOut>, Status> {
    // This also fixes a pre-existing hole: the insert used to accept any
    // `portfolio_id`, creating an asset pointing at a portfolio that does not
    // exist. A nonexistent portfolio is now 404 instead of 201-with-a-dangling-row.
    require(pool.inner(), user.id, portfolio_id, Access::Editor).await?;

    // Resolve BEFORE the connection is taken: the resolver is a network call, and holding a
    // pooled connection across it would make a slow provider a slow database. The check
    // above runs first so a request that is going to be refused spends no resolution.
    // The `source` is decided by where the venue came from: a request that stated one is a
    // human's choice (D3), and it outranks any later automated resolve for the life of the row.
    let identity = resolve_for_create(
        pool.inner(),
        resolver.inner().as_ref(),
        budget.inner(),
        user.id,
        &asset,
    )
    .await;

    // A transaction, where this used to be `pool.acquire()` and one statement. It buys one
    // thing: the identity row is written in it too, so an asset cannot land priced by its
    // label because the second write was lost. A commit failure is a 500 rather than a
    // silent success — sqlx rolls back on drop, so nothing was written if this returns.
    let mut tx = pool
        .inner()
        .begin()
        .await
        .map_err(|_| Status::InternalServerError)?;
    let res = crate::services::assets::insert_with_identity(
        &mut tx,
        portfolio_id,
        &asset,
        identity.as_ref(),
    )
    .await?;
    tx.commit()
        .await
        .map_err(|_| Status::InternalServerError)?;

    // The roadmap's check, at the only place it is cheap: one provider call per asset that is
    // actually being created, never one per previewed row. It cannot refuse the create - an
    // import proceeds when the provider is down (§7) - so its whole output is a sentence.
    //
    // After the commit, and by asset id, because `get_price` is asset-keyed now and the row
    // it needs is the one just written. A probe inside the transaction would hold a pool
    // connection across a network call, which is the rule this handler already states above.
    let mut warnings = Vec::new();
    // An asset with an ISIN that could not be resolved is priced by its label. That is the
    // designed degradation (§7), but it used to be silent: a 100-row import spends the
    // anonymous window during its creates, and every 429 became an identity-less asset with
    // no signal. The row's response now says so, and `--reresolve-identity` repairs it.
    if identity.is_none()
        && let Some(isin) = res.isin.as_deref().filter(|isin| !isin.is_empty())
    {
        warnings.push(format!(
            "could not resolve {isin} to a provider symbol (the provider was not asked, or              did not answer): this asset is priced by its label {} until it is re-resolved",
            res.symbol
        ));
    }
    let probe_symbol = identity
        .as_ref()
        .map(|i| i.provider_symbol.clone())
        .unwrap_or_else(|| res.symbol.clone());
    match priceability(
        currency_service.inner().as_ref(),
        res.id,
        &probe_symbol,
        res.isin.as_deref(),
        pool.inner(),
    )
    .await
    {
        Priceability::UnknownSymbol => warnings.push(format!(
            "the pricing provider does not know {probe_symbol}: reports will fail to price this \
             asset until it is renamed or re-resolved"
        )),
        Priceability::Priced | Priceability::ProviderDown => {}
    }

    Ok(Json(AssetOut {
        id: res.id,
        portfolio_id: res.portfolio_id,
        symbol: res.symbol,
        name: res.name,
        asset_type: res.asset_type,
        sector: res.sector,
        currency: res.currency,
        isin: res.isin,
        exchange: res.exchange,
        transactions: vec![],
        warnings,
    }))
}

/// What the provider answered about this asset, or `None` when it could not answer.
///
/// `None` is not an error here: §7's import column says a resolution failure must not fail a
/// write, because every row of a CSV import creates an asset and a provider outage would
/// otherwise take the whole import path with it. The asset is stored identity-less and priced
/// by its label, which is the state §13.1 repairs later.
///
/// Called before the transaction opens, so the network call is never holding a pooled
/// connection or a row lock.
async fn resolve_for_create(
    pool: &DbPool,
    resolver: &dyn IdentityResolver,
    budget: &crate::rate_limit::RequestBudget,
    user_id: i64,
    create: &AssetCreate,
) -> Option<crate::services::assets::Resolution> {
    use crate::services::identity::normalise_mic;
    let isin = create.isin.trim().to_ascii_uppercase();
    // An unknown MIC is `insert`'s refusal to make (`WriteError::MicInvalid`), not this
    // helper's: the venue is not resolvable here anyway, so `None` means "no venue stated"
    // and the query says `isin-unique` rather than claiming a venue was used.
    let mic = normalise_mic(&create.exchange).ok().flatten();
    resolve_for_pair(pool, resolver, budget, user_id, &isin, mic).await
}

/// One resolution request for an already-normalised ISIN and MIC.
///
/// The venue edit shares this with [`resolve_for_create`]: the request shape is the same, only
/// the caller's field layout differs. Both paths resolve before a connection is taken, so the
/// provider call never holds a pooled connection or a row lock.
async fn resolve_for_pair(
    pool: &DbPool,
    resolver: &dyn IdentityResolver,
    budget: &crate::rate_limit::RequestBudget,
    user_id: i64,
    isin: &str,
    mic: Option<String>,
) -> Option<crate::services::assets::Resolution> {
    use crate::services::identity::{ResolveOutcome, ResolveQuery};
    if isin.is_empty() {
        return None;
    }
    // The table first: a write must not pay a provider for an answer the preview (or any
    // tenant's earlier import) already stored. This is also what keeps a re-import of a
    // known statement free of provider calls.
    if let Some((provider_symbol, source)) =
        crate::services::identity_preview::known_identity_for(
            pool,
            resolver.provider(),
            isin,
            mic.as_deref(),
        )
        .await
    {
        return Some(crate::services::assets::Resolution {
            provider: resolver.provider().to_string(),
            provider_symbol,
            // A stored answer keeps the rule that produced it. A venue the caller stated
            // now is still a human choice when the row has to be written.
            source,
        });
    }
    // One request, charged against the same budget the preview spends. A refusal degrades
    // to "no resolution" — an asset must still be creatable — but the caller is told so.
    if budget.try_spend(user_id, 1).is_err() {
        return None;
    }
    let outcome = resolver
        .resolve_many(&[ResolveQuery {
            isin,
            mic: mic.as_deref(),
        }])
        .await;
    match outcome.into_iter().next()? {
        ResolveOutcome::Resolved { provider_symbol, .. } => {
            Some(crate::services::assets::Resolution {
                provider: resolver.provider().to_string(),
                provider_symbol,
                source: if mic.is_some() { "human" } else { "isin-unique" },
            })
        }
        _ => None,
    }
}

#[utoipa::path(
    patch,
    path = "/api/portfolios/<portfolio_id>/assets/<asset_id>",
    responses(
        (status = 200, description = "Asset updated", body = AssetOut),
        (status = 400, description = "The ISIN is malformed, or the venue is not a MIC this deployment knows. Nothing was written."),
        (status = 404, description = "Asset not found"),
        (status = 409, description = "Another asset in this portfolio already carries this ISIN. Nothing was written.")
    )
)]
#[patch("/portfolios/<portfolio_id>/assets/<asset_id>", data = "<update>")]
pub async fn update_asset(
    user: AuthedUser,
    portfolio_id: i64,
    asset_id: i64,
    pool: &State<DbPool>,
    resolver: &State<std::sync::Arc<dyn IdentityResolver>>,
    budget: &State<std::sync::Arc<crate::rate_limit::RequestBudget>>,
    update: Json<AssetUpdate>
) -> Result<Json<AssetOut>, Status> {
    require_asset_in(pool.inner(), user.id, portfolio_id, asset_id, Access::Editor).await?;

    // A venue is a human decision, so it is resolved and written the same way a create's is:
    // by the server, stored as `source='human'`. A junk MIC is a 400 here for the same reason
    // it is on create — the column's CHECK would otherwise surface it as a 500. An *empty*
    // venue is not a refusal and not a way to clear the column: it means "the statement did
    // not say", exactly as on create, so it is treated as absent.
    let body_exchange: Option<String> = match update.exchange.as_deref() {
        Some(raw) => normalise_mic(raw).map_err(|_| Status::BadRequest)?,
        None => None,
    };
    let body_isin = update.isin.as_ref().map(|s| s.trim().to_ascii_uppercase()).filter(|s| !s.is_empty());

    // What the row already carries, because a PATCH is a partial edit. The pair to resolve is
    // the one the request *completes*, not the one it happens to mention: a venue-only edit
    // used to store a venue its `provider_symbol` was never derived from, and an ISIN-only edit
    // used to answer 200 having written nothing at all. This route is the named repair path for
    // a row with a stored ISIN and no venue, so a 200 that fixes nothing is the worst answer it
    // can give.
    let stored = sqlx::query_as!(
        Asset,
        "SELECT * FROM assets WHERE id = $1 AND portfolio_id = $2",
        asset_id,
        portfolio_id
    )
    .fetch_optional(pool.inner())
    .await
    .map_err(|_| Status::InternalServerError)?
    .ok_or(Status::NotFound)?;
    let effective_isin = body_isin
        .clone()
        .or(stored.isin.clone())
        .unwrap_or_default();
    let effective_exchange = body_exchange.clone().or(stored.exchange.clone());
    // The pair the reads will key on changed — as opposed to a PATCH that re-states it, or
    // one that mentions no identity field at all. Everything below that invalidates cached
    // state is gated on this: a currency-only edit must not throw away a price history.
    let pair_changed = effective_isin != stored.isin.clone().unwrap_or_default()
        || effective_exchange != stored.exchange;

    // Create's two ISIN rules, restated for an edit so this route cannot store what a POST
    // would refuse: a bad check digit (400) and an ISIN a *different* asset in the same
    // portfolio already carries (409). Both run before anything is written, so a refusal is a
    // no-op, and both run before the resolve, so a refusal spends no provider request. The
    // check digit is only asked about when the body brought an ISIN — a stored one was checked
    // by the write that put it there.
    if let Some(isin) = &body_isin
        && !is_valid_isin(isin)
    {
        return Err(WriteError::IsinInvalid.into());
    }

    // The collision read tests the **effective pair**, not the fields the body happened to
    // mention, because the identity is `(isin, exchange)` and a PATCH can complete it from
    // either side. A venue-only edit is the case that mattered: with A = (ISIN X, XETR) and
    // B = (ISIN X, XAMS) side by side — legal, one ISIN legitimately at two venues —
    // `PATCH B {"exchange":"XETR"}` used to write the venue with no check at all and leave two
    // assets for one instrument at one venue, the split cost basis the predicate exists to
    // prevent, and two `known_identities` rows for one key with an arbitrary winner. The read
    // excludes this asset, so re-stating a row's own pair is still not a collision with itself.
    // A body naming neither field (currency only) changes no pair, so it spends no check and no
    // provider request; an asset with no ISIN anywhere in the pair has nothing to collide with.
    if !effective_isin.is_empty() && (body_isin.is_some() || body_exchange.is_some()) {
        crate::services::assets::ensure_isin_free(
            pool.inner(),
            portfolio_id,
            &effective_isin,
            effective_exchange.as_deref(),
            Some(asset_id),
        )
        .await?;
    }

    // Resolve before the connection is taken, for the same reason `create_asset` does: the
    // resolver is a network call, and holding a pooled connection or a row lock across it
    // would make a slow provider a slow database. A PATCH that says nothing about identity —
    // currency only, or an empty venue that means "absent" — never reaches this call, so it
    // spends no provider request and leaves the identity row alone. When the effective pair has
    // no ISIN to ask about there is nothing to resolve, and `resolve_for_pair` says so; the
    // human's words are still written, and no identity row is stored, which is create's posture
    // for a resolution the provider could not answer (§7).
    let identity = if body_isin.is_none() && body_exchange.is_none() {
        None
    } else {
        resolve_for_pair(
            pool.inner(),
            resolver.inner().as_ref(),
            budget.inner(),
            user.id,
            &effective_isin,
            effective_exchange.clone(),
        )
        .await
    };

    // The `AND portfolio_id = ?` predicates below stay on purpose. The guard and the writes
    // are separate statements; the predicate is what makes each write itself incapable of
    // crossing portfolios if the guard is ever refactored away.
    let mut tx = pool
        .inner()
        .begin()
        .await
        .map_err(|_| Status::InternalServerError)?;
    sqlx::query!(
        "UPDATE assets SET currency = $1 WHERE id = $2 AND portfolio_id = $3",
        &update.currency,
        asset_id,
        portfolio_id
    )
    .execute(&mut *tx)
    .await
    .map_err(|_| Status::InternalServerError)?;
    // Each supplied field is written on its own. They used to be nested, which is how an
    // ISIN-only edit silently discarded its ISIN.
    if let Some(venue) = &body_exchange {
        sqlx::query("UPDATE assets SET exchange = $1 WHERE id = $2 AND portfolio_id = $3")
            .bind(venue).bind(asset_id).bind(portfolio_id).execute(&mut *tx).await
            .map_err(|_| Status::InternalServerError)?;
    }
    if let Some(isin) = &body_isin {
        sqlx::query("UPDATE assets SET isin = $1 WHERE id = $2 AND portfolio_id = $3")
            .bind(isin).bind(asset_id).bind(portfolio_id).execute(&mut *tx).await
            .map_err(|_| Status::InternalServerError)?;
    }
    // What the read path was using before this edit: the stored provider symbol, or the
    // label when the asset had no resolution. Read inside the transaction so the comparison
    // and the write below cannot straddle another writer.
    let previous_symbol: Option<String> = sqlx::query_scalar(
        "SELECT provider_symbol FROM asset_pricing_identity
          WHERE asset_id = $1 AND provider = $2",
    )
    .bind(asset_id)
    .bind(resolver.provider())
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| Status::InternalServerError)?;

    if let Some(identity) = &identity {
        crate::services::assets::upsert_identity(&mut tx, asset_id, identity).await
            .map_err(|_| Status::InternalServerError)?;
        // A different provider symbol means the closes already stored belong to another
        // spelling of the instrument (or another instrument). `asset_prices` is keyed by the
        // asset, so they would otherwise be served as the new series — permanently, for a
        // closed historical window. The next read refetches under the new symbol.
        if previous_symbol.as_deref() != Some(identity.provider_symbol.as_str()) {
            crate::services::assets::clear_prices(&mut tx, asset_id).await
                .map_err(|_| Status::InternalServerError)?;
        }
    } else if pair_changed {
        // The pair changed and nothing could resolve it. Keeping the old row would describe
        // a different instrument — and `known_identities` reads it through the *new* pair,
        // so it would be served to every tenant's preview as a resolution. Drop both: the
        // asset falls back to its label, which is the honest state of an unresolved pair.
        crate::services::assets::clear_identity(&mut tx, asset_id).await
            .map_err(|_| Status::InternalServerError)?;
        crate::services::assets::clear_prices(&mut tx, asset_id).await
            .map_err(|_| Status::InternalServerError)?;
    }
    tx.commit()
        .await
        .map_err(|_| Status::InternalServerError)?;

    // The edit went through, but an identity change the provider could not resolve is a
    // material fact about the asset that the caller cannot see in the row: it is priced by
    // its label now. Say so, the way create does.
    let mut warnings = Vec::new();
    if pair_changed && identity.is_none() {
        warnings.push(format!(
            "the provider could not resolve {}: the previous resolution was cleared and this \
             asset is priced by its label {} until it is re-resolved",
            effective_isin, stored.symbol
        ));
    }

    let asset = sqlx::query_as!(
        Asset,
        "SELECT * FROM assets WHERE id = $1 AND portfolio_id = $2",
        asset_id,
        portfolio_id
    )
    .fetch_optional(pool.inner())
    .await
    .map_err(|_| Status::InternalServerError)?;

    match asset {
        Some(a) => Ok(Json(AssetOut {
            id: a.id,
            portfolio_id: a.portfolio_id,
            symbol: a.symbol,
            name: a.name,
            asset_type: a.asset_type,
            sector: a.sector,
            currency: a.currency,
            isin: a.isin,
            exchange: a.exchange,
            transactions: vec![],
            warnings,
        })),
        None => Err(Status::NotFound),
    }
}

/// The body of `DELETE /api/assets/<id>`, in the three states the route must tell apart.
///
/// Rocket's own `Option<Json<T>>` collapses all three into `None` (`rocket-0.5.1`,
/// `data/from_data.rs`: `Error(..) | Forward(..) => Success(None)`), and on this route
/// `None` means "the question". A request whose body failed to parse would therefore be
/// answered with `409 asset_not_empty`, which reads to a programmatic caller as "now you
/// may proceed" — the opposite of what happened. The safe half of that behaviour is kept
/// (a body that did not parse deletes nothing); only the silence about it goes.
///
/// The content type is deliberately not consulted. The parse is the check, and a
/// destructive endpoint that refuses a well-formed body because the caller forgot a
/// header is a stricter contract than the rest of this API holds anyone to.
pub enum DeleteBody {
    /// No body at all: the question, "may I delete this?"
    Absent,
    /// The answer: "yes, exactly these rows."
    Confirmed(Vec<i64>),
    /// A body arrived and it was not `{"transaction_ids":[…]}` JSON, or it was too large
    /// to read whole. Nothing was parsed and nothing will be deleted.
    Malformed,
}

#[rocket::async_trait]
impl<'r> FromData<'r> for DeleteBody {
    type Error = std::convert::Infallible;

    async fn from_data(req: &'r Request<'_>, data: Data<'r>) -> data::Outcome<'r, Self> {
        // The limit `Json` would have applied, so the bodies this guard cannot read are
        // the ones `Json` could not have read either.
        let limit = req.limits().get("json").unwrap_or(Limits::JSON);
        let capped = match data.open(limit).into_bytes().await {
            Ok(c) => c,
            // An I/O failure is not the caller's bad JSON, but it is equally unreadable,
            // and the answer to an unreadable body is the same either way.
            Err(_) => return Outcome::Success(DeleteBody::Malformed),
        };
        if capped.value.is_empty() {
            Outcome::Success(DeleteBody::Absent)
        } else if !capped.is_complete() {
            Outcome::Success(DeleteBody::Malformed)
        } else {
            match serde_json::from_slice::<AssetDeleteConfirm>(&capped.value) {
                Ok(c) => Outcome::Success(DeleteBody::Confirmed(c.transaction_ids)),
                Err(_) => Outcome::Success(DeleteBody::Malformed),
            }
        }
    }
}

/// Postgres' `foreign_key_violation`.
fn is_fk_violation(e: &sqlx::Error) -> bool {
    e.as_database_error()
        .is_some_and(|d| d.code().as_deref() == Some("23503"))
}

#[utoipa::path(
    delete,
    path = "/api/assets/<id>",
    request_body(
        content = Option<AssetDeleteConfirm>,
        description = "Required when the asset still has transactions: the exact ids the caller is authorizing. Omit it (or send an empty list for an asset with no transactions) to ask whether the asset can be deleted.",
        content_type = "application/json"
    ),
    responses(
        (status = 204, description = "Asset deleted"),
        (status = 400, description = "The body did not parse, or a named transaction is not this asset's. Nothing was deleted.", body = ApiError),
        (status = 404, description = "Asset not found", body = ApiError),
        (status = 409, description = "The asset still has transactions, or the set named no longer matches the asset's. Nothing was deleted.", body = ApiError)
    )
)]
#[delete("/assets/<id>", data = "<body>")]
pub async fn delete_asset(
    user: AuthedUser,
    id: i64,
    pool: &State<DbPool>,
    body: DeleteBody,
) -> Result<Status, (Status, Json<ApiError>)> {
    // A bare `Status` used to be the error type here, which is how a foreign-key violation
    // reached the browser as a nameless 500: the UI could only say "Failed to delete
    // asset" about a refusal that was really "this asset has transactions". Every refusal
    // now carries the `{error, detail}` shape `delete_portfolio` and the staged-batch
    // routes already give theirs.
    let reject = |status: Status, code: &'static str, detail: String| {
        (
            status,
            Json(ApiError {
                error: code,
                detail,
                transactions: None,
            }),
        )
    };
    // The count goes as a field as well as in the prose. A UI that lifted the number out
    // of `detail` would be parsing a sentence to decide what a destructive confirm says,
    // and the sentence is allowed to change.
    let reject_count = |status: Status, code: &'static str, detail: String, transactions: usize| {
        (
            status,
            Json(ApiError {
                error: code,
                detail,
                transactions: Some(transactions as i64),
            }),
        )
    };
    let as_reject = |status: Status| {
        let code = match status.code {
            401 => "unauthorized",
            403 => "forbidden",
            404 => "not_found",
            _ => "error",
        };
        reject(status, code, status.reason().unwrap_or("refused").to_string())
    };

    require_asset(pool.inner(), user.id, id, Access::Owner)
        .await
        .map_err(as_reject)?;

    // One route answers both halves: no body is the question ("may I delete this?"), a
    // body is the answer ("yes, these"). `DeleteBody` is what keeps a third state — a
    // body that arrived and did not parse — from being mistaken for the question.
    let confirm = match body {
        DeleteBody::Absent => None,
        DeleteBody::Confirmed(ids) => Some(ids),
        DeleteBody::Malformed => {
            return Err(reject(
                Status::BadRequest,
                "malformed_body",
                "the body was not `{\"transaction_ids\":[…]}` JSON; nothing was deleted".to_string(),
            ));
        }
    };

    // One transaction from here to the end, and it opens by locking the asset row.
    // `SELECT … FOR UPDATE` is not tidiness: an INSERT into `transactions` takes
    // `KEY SHARE` on the parent `assets` row, which `FOR UPDATE` conflicts with, so
    // holding it is what keeps the set read below from growing underneath the delete.
    // Read the set *outside* the transaction and the race the id list exists to close
    // comes straight back — a row committed after the read passes the equality check,
    // is not named so is not deleted, and the asset delete then dies on the foreign key
    // with a 500. That is the exact nameless-500 failure this route was rewritten to
    // remove, so the ordering is load-bearing and not stylistic.
    let mut tx = pool
        .begin()
        .await
        .map_err(|_| as_reject(Status::InternalServerError))?;

    // The lock doubles as the existence check: no row to lock means the asset went away
    // after `require_asset`, which is a 404 and not a delete.
    if sqlx::query!("SELECT id FROM assets WHERE id = $1 FOR UPDATE", id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| as_reject(Status::InternalServerError))?
        .is_none()
    {
        return Err(as_reject(Status::NotFound));
    }

    // Read the asset's own transactions, in full, rather than a count. The set is both
    // halves of the design: it is what a refusal names, and it is what the named set is
    // checked against. Asking the server rather than trusting the client's copy is the
    // point — the client's copy is a rendering, and this is the destructive path.
    // No `ORDER BY`: `have` is sorted below, and a sort on every probe to save a sort on
    // the rarer half is the wrong trade.
    let actual: Vec<i64> = sqlx::query_scalar!("SELECT id FROM transactions WHERE asset_id = $1", id)
        .fetch_all(&mut *tx)
        .await
        .map_err(|_| as_reject(Status::InternalServerError))?;

    let named = match confirm {
        None => {
            // The probe. Nothing is deleted on this path, ever.
            if actual.is_empty() {
                Vec::new()
            } else {
                return Err(reject_count(
                    Status::Conflict,
                    "asset_not_empty",
                    format!(
                        "{} transaction(s) reference this asset; repeat with the ids you are authorizing",
                        actual.len()
                    ),
                    actual.len(),
                ));
            }
        }
        Some(ids) => {
            let mut have = actual.clone();
            have.sort_unstable();

            // `require_asset` proved the caller owns *the asset*. It says nothing about
            // the ids in the body, and without this check the route would be a bulk
            // transaction-delete for any id anyone guessed. Rejected whole, not
            // filtered: a request that names a stranger's row is not a request with one
            // row too many, it is a request that should not be honored at all.
            //
            // Binary search rather than `actual.contains`, which is quadratic in a shape
            // where both sides are legitimately large — a single imported broker account
            // is thousands of rows, and a confirm dialog that takes half a second to
            // refuse is a dialog people blame the browser for.
            if let Some(foreign) = ids.iter().find(|t| have.binary_search(t).is_err()) {
                return Err(reject(
                    Status::BadRequest,
                    "foreign_transaction",
                    format!("transaction {foreign} is not a transaction of asset {id}"),
                ));
            }

            // Exact set equality, both directions. Rows the caller did not name means
            // something arrived after they looked; named rows that are gone means their
            // view is stale. Either way the human re-looks; the delete does not guess.
            let mut want = ids.clone();
            want.sort_unstable();
            want.dedup();
            if have != want {
                return Err(reject_count(
                    Status::Conflict,
                    "asset_changed",
                    format!(
                        "the asset now has {} transaction(s); the {} named are no longer the set",
                        actual.len(),
                        want.len()
                    ),
                    actual.len(),
                ));
            }
            want
        }
    };

    // Inside that transaction the order is load-bearing rather than tidy:
    // `split_sync.asset_id` and `transactions.asset_id` both reference `assets(id)`
    // with no `ON DELETE CASCADE` (`0001_init.sql:63`, `:113`), and
    // `tests/foreign_keys_test.rs` pins that none of the six foreign keys cascades. The
    // SQLite schema had no foreign key on `split_sync` at all, so the old order — asset
    // first, throttle row second — did work; the constraint arrived with Postgres and
    // made the ordering a fact instead of a habit.

    // The asset's split-sync throttle row goes with it. Not a correctness requirement —
    // `assets.id` is an identity column, so the id is never handed to a later asset and
    // a stale row cannot mis-throttle anything. This just stops the throttle table
    // keeping one permanent row per asset the user ever deleted.
    sqlx::query!("DELETE FROM split_sync WHERE asset_id = $1", id)
        .execute(&mut *tx)
        .await
        .map_err(|_| as_reject(Status::InternalServerError))?;

    // Deleted by the named ids, not by `WHERE asset_id = $1`, even though the check
    // above just proved the two are the same set. They stop being the same set the
    // moment anything writes between the check and this statement, and the whole point
    // of the id list is that a row nobody named survives. The row lock taken above is
    // what makes that moment impossible today; the scope is what keeps it impossible if
    // someone later moves the lock or the read.
    //
    // Stated plainly because it is not covered: no test in `asset_delete_test.rs` fails
    // if this line becomes `WHERE asset_id = $1`, because proving the difference needs a
    // write injected between the equality check and this statement, and there is no seam
    // to inject one through. It is defense in depth behind a check that is tested, not a
    // guarantee this suite holds.
    //
    // `= ANY($2)` with an array bind rather than a hand-built `IN ($1,$2,…)`:
    // `portfolios.rs:158` builds its placeholder list by hand and can afford to, because
    // it is a read of a portfolio's assets. This is the destructive path, and a built
    // list inherits Postgres' 65535-parameter ceiling — an asset with more transactions
    // than that would fail here forever, with no way to name them. An array bind has one
    // parameter, no `format!`, and stays a compile-time-checked macro.
    if !named.is_empty() {
        sqlx::query!(
            "DELETE FROM transactions WHERE asset_id = $1 AND id = ANY($2)",
            id,
            &named
        )
        .execute(&mut *tx)
        .await
        .map_err(|_| as_reject(Status::InternalServerError))?;
    }

    let res = sqlx::query!("DELETE FROM assets WHERE id = $1", id)
        .execute(&mut *tx)
        .await
        .map_err(|e| {
            // Unreachable while the row lock is held, and still worth naming: a 23503
            // here means a transaction exists that nobody authorized, which is the
            // `asset_changed` refusal wearing a stack trace. It must not become the
            // nameless 500 this route used to answer with.
            if is_fk_violation(&e) {
                reject(
                    Status::Conflict,
                    "asset_changed",
                    "a transaction appeared while the delete was running; nothing was deleted"
                        .to_string(),
                )
            } else {
                as_reject(Status::InternalServerError)
            }
        })?;

    if res.rows_affected() == 0 {
        return Err(as_reject(Status::NotFound));
    }

    tx.commit()
        .await
        .map_err(|_| as_reject(Status::InternalServerError))?;
    Ok(Status::NoContent)
}

#[utoipa::path(
    post,
    path = "/api/portfolios/<portfolio_id>/assets/<asset_id>/transactions",
    responses(
        (status = 201, description = "Transaction created", body = TransactionOut),
        (status = 404, description = "Asset not found")
    )
)]
#[post("/portfolios/<portfolio_id>/assets/<asset_id>/transactions", data = "<tx>")]
pub async fn create_transaction(
    user: AuthedUser,
    portfolio_id: i64,
    asset_id: i64,
    pool: &State<DbPool>,
    tx: Json<TransactionCreate>
) -> Result<Json<TransactionOut>, Status> {
    require_asset_in(pool.inner(), user.id, portfolio_id, asset_id, Access::Editor).await?;

    // Kept: this row is the data the handler validates against (asset type, symbol),
    // not the authorization decision.
    let asset = sqlx::query_as!(
        Asset,
        "SELECT * FROM assets WHERE id = $1 AND portfolio_id = $2",
        asset_id,
        portfolio_id
    )
    .fetch_optional(pool.inner())
    .await
    .map_err(|_| Status::InternalServerError)?;

    if asset.is_none() {
        return Err(Status::NotFound);
    }

    let mut conn = pool
        .inner()
        .acquire()
        .await
        .map_err(|_| Status::InternalServerError)?;
    let res = crate::services::transactions::insert(&mut conn, asset_id, &tx).await?;

    Ok(Json(TransactionOut {
        id: res.id,
        asset_id: res.asset_id,
        r#type: res.r#type,
        quantity: crate::db_types::str_to_decimal(&res.quantity),
        price: crate::db_types::str_to_decimal(&res.price),
        fee: crate::db_types::str_to_decimal(&res.fee),
        date: res.date,
        provenance_portfolio_id: res.provenance_portfolio_id,
        provenance_portfolio_name: res.provenance_portfolio_name,
    }))
}

#[utoipa::path(
    get,
    path = "/api/portfolios/<portfolio_id>/transactions",
    responses(
        (status = 200, description = "List of transactions", body = [TransactionOut]),
        (status = 404, description = "Portfolio not found")
    )
)]
#[get("/portfolios/<portfolio_id>/transactions")]
pub async fn list_portfolio_transactions(user: AuthedUser, portfolio_id: i64, pool: &State<DbPool>) -> Result<Json<Vec<TransactionOut>>, Status> {
    require(pool.inner(), user.id, portfolio_id, Access::Viewer).await?;
    let asset_ids = sqlx::query_scalar!("SELECT id FROM assets WHERE portfolio_id = $1 ORDER BY id", portfolio_id)
        .fetch_all(pool.inner())
        .await
        .map_err(|_| Status::InternalServerError)?;

    if asset_ids.is_empty() {
        return Ok(Json(vec![]));
    }

    let mut all_txs = Vec::new();
    for id in asset_ids {
        let txs = sqlx::query_as!(
            Transaction,
            // `ORDER BY id` is what makes the sort below total. The handler re-sorts by
            // date descending with a *stable* sort, so same-day transactions keep
            // whatever order the database returned — and with no `ORDER BY` that was
            // whatever the planner produced, which moves when a row is updated. `id` is
            // insertion order, which is the order the file-backed build returned.
            "SELECT t.id, t.asset_id, t.type, t.quantity, t.price, t.fee, t.date,
                    t.provenance_portfolio_id, p.name AS provenance_portfolio_name
             FROM transactions t
             JOIN portfolios p ON p.id = t.provenance_portfolio_id
             WHERE t.asset_id = $1 ORDER BY t.id",
            id
        )
        .fetch_all(pool.inner())
        .await
        .map_err(|_| Status::InternalServerError)?;
        all_txs.extend(txs);
    }
    all_txs.sort_by(|a, b| b.date.cmp(&a.date));

    let out = all_txs.into_iter().map(|t| TransactionOut {

        id: t.id,
        asset_id: t.asset_id,
        r#type: t.r#type,
        quantity: crate::db_types::str_to_decimal(&t.quantity),
        price: crate::db_types::str_to_decimal(&t.price),
        fee: crate::db_types::str_to_decimal(&t.fee),
        date: t.date,
        provenance_portfolio_id: t.provenance_portfolio_id,
        provenance_portfolio_name: t.provenance_portfolio_name,
    }).collect();

    Ok(Json(out))
}

#[utoipa::path(
    delete,
    path = "/api/transactions/<id>",
    responses(
        (status = 204, description = "Transaction deleted"),
        (status = 404, description = "Transaction not found")
    )
)]
#[delete("/transactions/<id>")]
pub async fn delete_transaction(user: AuthedUser, id: i64, pool: &State<DbPool>) -> Result<Status, Status> {
    require_transaction(pool.inner(), user.id, id, Access::Editor).await?;
    let res = sqlx::query!("DELETE FROM transactions WHERE id = $1", id)
        .execute(pool.inner())
        .await
        .map_err(|_| Status::InternalServerError)?;

    if res.rows_affected() == 0 {
        return Err(Status::NotFound);
    }

    Ok(Status::NoContent)
}
