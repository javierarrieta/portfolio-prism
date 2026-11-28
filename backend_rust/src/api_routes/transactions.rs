use rocket::{State, serde::json::Json, http::Status};
use serde_json::{Value, json};
use crate::db::DbPool;
use crate::models::{Asset, Transaction};
use crate::schemas::{AssetCreate, AssetDeleteConfirm, AssetOut, AssetUpdate, TransactionCreate, TransactionOut};
use crate::services::currency_service::CurrencyService;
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
    _currency_service: &State<std::sync::Arc<CurrencyService>>,
    asset: Json<AssetCreate>
) -> Result<Json<AssetOut>, Status> {
    // This also fixes a pre-existing hole: the insert used to accept any
    // `portfolio_id`, creating an asset pointing at a portfolio that does not
    // exist. A nonexistent portfolio is now 404 instead of 201-with-a-dangling-row.
    require(pool.inner(), user.id, portfolio_id, Access::Editor).await?;

    let mut conn = pool
        .inner()
        .acquire()
        .await
        .map_err(|_| Status::InternalServerError)?;
    let res = crate::services::assets::insert(&mut conn, portfolio_id, &asset).await?;

    Ok(Json(AssetOut {
        id: res.id,
        portfolio_id: res.portfolio_id,
        symbol: res.symbol,
        name: res.name,
        asset_type: res.asset_type,
        sector: res.sector,
        currency: res.currency,
        isin: res.isin,
        transactions: vec![],
    }))
}

#[utoipa::path(
    patch,
    path = "/api/portfolios/<portfolio_id>/assets/<asset_id>",
    responses(
        (status = 200, description = "Asset updated", body = AssetOut),
        (status = 404, description = "Asset not found")
    )
)]
#[patch("/portfolios/<portfolio_id>/assets/<asset_id>", data = "<update>")]
pub async fn update_asset(
    user: AuthedUser,
    portfolio_id: i64,
    asset_id: i64,
    pool: &State<DbPool>,
    update: Json<AssetUpdate>
) -> Result<Json<AssetOut>, Status> {
    require_asset_in(pool.inner(), user.id, portfolio_id, asset_id, Access::Editor).await?;

    // The `AND portfolio_id = ?` predicate below stays on purpose. The guard and the
    // write are two statements; the predicate is what makes the write itself
    // incapable of crossing portfolios if the guard is ever refactored away.
    sqlx::query!(
        "UPDATE assets SET currency = $1 WHERE id = $2 AND portfolio_id = $3",
        &update.currency,
        asset_id,
        portfolio_id
    )
    .execute(pool.inner())
    .await
    .map_err(|_| Status::InternalServerError)?;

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
            transactions: vec![],
        })),
        None => Err(Status::NotFound),
    }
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
        (status = 400, description = "A named transaction is not this asset's", body = Value),
        (status = 404, description = "Asset not found"),
        (status = 409, description = "The asset still has transactions, or the set named no longer matches the asset's. Nothing was deleted.", body = Value)
    )
)]
#[delete("/assets/<id>", data = "<confirm>")]
pub async fn delete_asset(
    user: AuthedUser,
    id: i64,
    pool: &State<DbPool>,
    confirm: Option<Json<AssetDeleteConfirm>>,
) -> Result<Status, (Status, Json<Value>)> {
    // A bare `Status` used to be the error type here, which is how a foreign-key violation
    // reached the browser as a nameless 500: the UI could only say "Failed to delete
    // asset" about a refusal that was really "this asset has transactions". Every refusal
    // now carries the `{error, detail}` shape `delete_portfolio` and the staged-batch
    // routes already give theirs.
    let reject = |status: Status, code: &'static str, detail: String| {
        (status, Json(json!({ "error": code, "detail": detail })))
    };
    // The count goes as a field as well as in the prose. A UI that lifted the number out
    // of `detail` would be parsing a sentence to decide what a destructive confirm says,
    // and the sentence is allowed to change.
    let reject_count = |status: Status, code: &'static str, detail: String, transactions: usize| {
        (
            status,
            Json(json!({ "error": code, "detail": detail, "transactions": transactions })),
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

    // `Option<Json<_>>` because one route answers both halves: no body is the question
    // ("may I delete this?"), a body is the answer ("yes, these"). The cost of the
    // `Option` is that Rocket's guard turns a *malformed* body into `None` too, so a
    // broken request reads as a question rather than a 400. That direction is the safe
    // one to fail in — a body that failed to parse deletes nothing — so it is accepted
    // here rather than worked around with a second route on the same path.
    let confirm = confirm.map(|Json(c)| c.transaction_ids);

    // Read the asset's own transactions, in full, rather than a count. The set is both
    // halves of the design: it is what a refusal names, and it is what the named set is
    // checked against. Asking the server rather than trusting the client's copy is the
    // point — the client's copy is a rendering, and this is the destructive path.
    let actual: Vec<i64> = sqlx::query_scalar!(
        "SELECT id FROM transactions WHERE asset_id = $1 ORDER BY id",
        id
    )
    .fetch_all(pool.inner())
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

    // One transaction, and the order is load-bearing rather than tidy:
    // `split_sync.asset_id` and `transactions.asset_id` both reference `assets(id)`
    // with no `ON DELETE CASCADE` (`0001_init.sql:63`, `:113`), and
    // `tests/foreign_keys_test.rs` pins that none of the six foreign keys cascades. The
    // SQLite schema had no foreign key on `split_sync` at all, so the old order — asset
    // first, throttle row second — did work; the constraint arrived with Postgres and
    // made the ordering a fact instead of a habit.
    let mut tx = pool
        .begin()
        .await
        .map_err(|_| as_reject(Status::InternalServerError))?;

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
    // of the id list is that a row nobody named survives.
    //
    // Stated plainly because it is not covered: no test in `asset_delete_test.rs` fails
    // if this line becomes `WHERE asset_id = $1`, because proving the difference needs a
    // write injected between the equality check and this statement, and there is no seam
    // to inject one through. It is defense in depth behind a check that is tested, not a
    // guarantee this suite holds.
    if !named.is_empty() {
        // Built by hand because the id list is variable-length — the same shape
        // `portfolios.rs:158` uses for the same reason, and one of the few places in
        // this crate where a statement is not a literal.
        // Numbered from 2, not from 1 as `portfolios.rs:158` does: that route has no other
        // bind, this one has already taken `$1` for the asset id. Numbering from 1 here
        // rebinds `$1` to the first transaction id, so the statement matches nothing and
        // the asset delete underneath it fails on the foreign key it was supposed to
        // have cleared.
        let placeholders: Vec<String> = (2..=named.len() + 1).map(|n| format!("${n}")).collect();
        let sql = format!(
            "DELETE FROM transactions WHERE asset_id = $1 AND id IN ({})",
            placeholders.join(",")
        );
        let mut q = sqlx::query(&sql).bind(id);
        for t in &named {
            q = q.bind(t);
        }
        q.execute(&mut *tx)
            .await
            .map_err(|_| as_reject(Status::InternalServerError))?;
    }

    let res = sqlx::query!("DELETE FROM assets WHERE id = $1", id)
        .execute(&mut *tx)
        .await
        .map_err(|_| as_reject(Status::InternalServerError))?;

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
            "SELECT * FROM transactions WHERE asset_id = $1 ORDER BY id",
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
