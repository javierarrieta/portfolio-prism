use rocket::{State, serde::json::Json, http::Status};
use rocket::data::{Data, FromData, Outcome, Limits};
use rocket::http::Header;
use rocket::request::Request;
use rocket::response::{self, Responder};
use crate::db::DbPool;
use std::collections::HashMap;
use crate::models::{Portfolio as DbPortfolio, Asset as DbAsset, Transaction as DbTransaction};
use crate::schemas::{
    ApiError, AssetOut, MoveAssetRequest, MoveAssetResponse, PortfolioCreate, PortfolioOut,
    PortfolioUpdate, TransactionOut,
};
use crate::access::{require, require_asset_in, Access};
use crate::auth::guard::AuthedUser;

/// The common error response for portfolio writes.  The response type owns its
/// status and optional retry header; a tuple cannot carry `Retry-After` on a 503.
pub struct ApiFailure {
    status: Status,
    retry_after: bool,
    body: Json<ApiError>,
}

impl ApiFailure {
    pub fn new(
        status: Status,
        code: &'static str,
        detail: impl Into<String>,
        transactions: Option<i64>,
    ) -> Self {
        Self {
            status,
            retry_after: false,
            body: Json(ApiError {
                error: code,
                detail: detail.into(),
                transactions,
            }),
        }
    }

    pub fn not_found(detail: impl Into<String>) -> Self {
        Self::new(Status::NotFound, "not_found", detail, None)
    }

    pub fn conflict(code: &'static str, detail: impl Into<String>) -> Self {
        Self::new(Status::Conflict, code, detail, None)
    }

    pub fn unprocessable(code: &'static str, detail: impl Into<String>) -> Self {
        Self::new(Status::UnprocessableEntity, code, detail, None)
    }

    pub fn service_unavailable() -> Self {
        Self {
            status: Status::ServiceUnavailable,
            retry_after: true,
            body: Json(ApiError {
                error: "service_unavailable",
                detail: "the move hit a retryable database condition; try again".into(),
                transactions: None,
            }),
        }
    }

    pub fn internal(detail: impl Into<String>) -> Self {
        Self::new(Status::InternalServerError, "internal_error", detail, None)
    }

    pub fn from_status(status: Status) -> Self {
        if status == Status::NotFound {
            Self::not_found("resource not found")
        } else if status == Status::Unauthorized {
            Self::new(status, "unauthorized", "authentication required", None)
        } else if status == Status::Forbidden {
            Self::new(status, "forbidden", "access denied", None)
        } else if status == Status::BadRequest {
            Self::new(status, "bad_request", "bad request", None)
        } else if status == Status::Conflict {
            Self::new(status, "conflict", "conflict", None)
        } else if status == Status::ServiceUnavailable {
            Self::service_unavailable()
        } else {
            Self::internal("database failure")
        }
    }

    pub fn from_move_error(err: crate::services::move_assets::MoveError) -> Self {
        use crate::services::move_assets::MoveError;
        match err {
            MoveError::SamePortfolio => Self::new(
                Status::BadRequest,
                "same_portfolio",
                "source and destination are the same portfolio",
                None,
            ),
            MoveError::AmbiguousIdentity(detail) => Self::conflict("ambiguous_identity", detail),
            MoveError::SplitConflict(detail) => Self::conflict("split_conflict", detail),
            MoveError::ConcurrentChange(detail) => Self::conflict("concurrent_change", detail),
            MoveError::Retryable => Self::service_unavailable(),
            MoveError::Database => Self::internal("database failure; nothing changed"),
        }
    }
}

impl<'r> Responder<'r, 'static> for ApiFailure {
    fn respond_to(self, req: &'r Request<'_>) -> response::Result<'static> {
        let mut response = self.body.respond_to(req)?;
        response.set_status(self.status);
        if self.retry_after {
            response.adjoin_header(Header::new("Retry-After", "2"));
        }
        Ok(response)
    }
}

/// Body extractor for the move route. Follows the `DeleteBody` pattern in
/// `transactions.rs`: parse once, return a tri-state, and let the route decide
/// the error response. Authorization runs before this is inspected, so a
/// malformed body from a non-owner gets a 404, not a 422.
///
/// The parse is two-step: first into `serde_json::Value` so we can distinguish
/// an invalid `collision_survivor` from a generic malformed body, then into
/// `MoveAssetRequest`. This preserves the specific error code the API contract
/// documents.
pub enum MoveBody {
    Valid(MoveAssetRequest),
    InvalidCollisionSurvivor,
    Malformed,
}

#[rocket::async_trait]
impl<'r> FromData<'r> for MoveBody {
    type Error = std::convert::Infallible;

    async fn from_data(req: &'r Request<'_>, data: Data<'r>) -> Outcome<'r, Self> {
        let limit = req.limits().get("json").unwrap_or(Limits::JSON);
        let capped = match data.open(limit).into_bytes().await {
            Ok(c) => c,
            Err(_) => return Outcome::Success(MoveBody::Malformed),
        };
        if !capped.is_complete() {
            return Outcome::Success(MoveBody::Malformed);
        }
        // First parse into Value to inspect collision_survivor specifically.
        let value: serde_json::Value = match serde_json::from_slice(&capped.value) {
            Ok(v) => v,
            Err(_) => return Outcome::Success(MoveBody::Malformed),
        };
        if let Some(survivor) = value.get("collision_survivor") {
            if !survivor.is_null() {
                match survivor.as_str() {
                    Some("destination") | Some("source") => {}
                    _ => return Outcome::Success(MoveBody::InvalidCollisionSurvivor),
                }
            }
        }
        match serde_json::from_value::<MoveAssetRequest>(value) {
            Ok(req) => Outcome::Success(MoveBody::Valid(req)),
            Err(_) => Outcome::Success(MoveBody::Malformed),
        }
    }
}

#[utoipa::path(
    post,
    path = "/api/portfolios/",
    responses(
        (status = 201, description = "Portfolio created", body = PortfolioOut),
        (status = 400, description = "Bad request")
    )
)]
#[post("/", data = "<portfolio>")]
pub async fn create_portfolio(
    user: AuthedUser,
    pool: &State<DbPool>,
    portfolio: Json<PortfolioCreate>
) -> Result<Json<PortfolioOut>, Status> {
    // The creator is the owner. There is no other write path for owner_id in this
    // change, which is what makes ownership trustworthy.
    // The column list is spelled out instead of `RETURNING *` because `owner_id` is
    // not part of `models::Portfolio` (it is an authorization column, not a response
    // field), and `query_as!` builds the struct from the described columns.
    let res = sqlx::query_as!(
        DbPortfolio,
        "INSERT INTO portfolios (name, description, currency, base_currency, owner_id)
         VALUES ($1, $2, $3, $4, $5)
         RETURNING id, name, description, currency, base_currency",
        &portfolio.name,
        portfolio.description.as_deref(),
        &portfolio.currency,
        &portfolio.currency, // Using currency as base_currency default
        user.id
    )
    .fetch_one(pool.inner())
    .await;

    match res {
        Ok(p) => {
            let assets = fetch_assets_for_portfolio(pool.inner(), p.id).await
                .map_err(|_| Status::InternalServerError)?;
            Ok(Json(PortfolioOut {
                id: p.id,
                name: p.name,
                description: p.description,
                currency: p.currency,
                base_currency: p.base_currency,
                assets,
                splits_last_synced_at: split_sync_age(pool.inner(), p.id).await
                    .map_err(|_| Status::InternalServerError)?,
            }))
        },
        Err(_) => Err(Status::InternalServerError),
    }
}

/// Oldest split-sync timestamp across a portfolio's assets, or `None` when the
/// portfolio is not fully covered (#50).
///
/// `None` means "at least one asset here has never had its splits looked up", which
/// covers both the never-synced-at-all portfolio and the one where an asset was added
/// after the last sync. Collapsing those is deliberate: the actionable state is the
/// same, and the alternative — reporting the age of the assets that *were* synced —
/// is exactly the silent staleness this field exists to prevent.
///
/// `MIN` over the covered assets rather than `MAX`: the portfolio is only as fresh as
/// its least recently synced holding.
pub async fn split_sync_age(pool: &DbPool, portfolio_id: i64) -> Result<Option<String>, sqlx::Error> {
    // `oldest` is a `DATE`, and `String` is not a decodable target for a Postgres
    // `DATE` (`sqlx-postgres`'s `str` accepts TEXT/NAME/BPCHAR/VARCHAR/UNKNOWN and
    // nothing else), so `query!` infers `chrono::NaiveDate` for it. The day is
    // formatted here, at the edge, which keeps `splits_last_synced_at` the `%Y-%m-%d`
    // string the API has always returned.
    // The `!` suffix on an alias is sqlx's column-nullability override
    // (`sqlx-macros-core` `output::ColumnDecl::parse`): an unadorned scalar subquery is
    // described as nullable, which would type `total`/`synced` as `Option<i64>` and
    // force a default onto a NULL that the old `i64` decode would have raised on.
    // `COUNT(*)` in a scalar subquery always returns exactly one row, so non-null is
    // the truth, and the override keeps a NULL a runtime error rather than a silent 0.
    let row = sqlx::query!(
        r#"SELECT (SELECT COUNT(*) FROM assets WHERE portfolio_id = $1) AS "total!",
                (SELECT COUNT(*) FROM assets a JOIN split_sync s ON s.asset_id = a.id
                  WHERE a.portfolio_id = $2) AS "synced!",
                (SELECT MIN(s.last_synced_at) FROM assets a JOIN split_sync s ON s.asset_id = a.id
                  WHERE a.portfolio_id = $3) AS oldest"#,
        portfolio_id,
        portfolio_id,
        portfolio_id
    )
    .fetch_one(pool)
    .await?;

    Ok(if row.total > 0 && row.synced == row.total {
        row.oldest.map(|d| d.format("%Y-%m-%d").to_string())
    } else {
        None
    })
}

/// Batch form for `list_portfolios`, so the dashboard does not pay one query per
/// portfolio. Same semantics as `split_sync_age`.
pub async fn split_sync_ages(pool: &DbPool) -> Result<HashMap<i64, Option<String>>, sqlx::Error> {
    // Same `!` nullability override and for the same reason as `split_sync_age`.
    let rows = sqlx::query!(
        r#"SELECT p.id,
                (SELECT COUNT(*) FROM assets a WHERE a.portfolio_id = p.id) AS "total!",
                (SELECT COUNT(*) FROM assets a JOIN split_sync s ON s.asset_id = a.id
                  WHERE a.portfolio_id = p.id) AS "synced!",
                (SELECT MIN(s.last_synced_at) FROM assets a JOIN split_sync s ON s.asset_id = a.id
                  WHERE a.portfolio_id = p.id) AS oldest
         FROM portfolios p"#
    )
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.id,
                if row.total > 0 && row.synced == row.total {
                    row.oldest.map(|d| d.format("%Y-%m-%d").to_string())
                } else {
                    None
                },
            )
        })
        .collect())
}

async fn fetch_assets_for_portfolio(pool: &DbPool, portfolio_id: i64) -> Result<Vec<AssetOut>, sqlx::Error> {
    // `ORDER BY id`, and it is not decoration. Under SQLite these rows came back in
    // rowid order, which is insertion order, so the asset list was stable and an edit
    // left a row where it was. Postgres puts an updated tuple at the end of the heap,
    // so with no `ORDER BY` every `update_asset` moved that asset to the bottom of the
    // list — a user-visible change from the engine switch, caused only by the planner
    // being free. `id` is the ordering that reproduces the old behaviour: it is the
    // insertion order, and it is a total order, so there is no tie left to break.
    let assets = sqlx::query_as!(
        DbAsset,
        "SELECT * FROM assets WHERE portfolio_id = $1 ORDER BY id",
        portfolio_id
    )
    .fetch_all(pool)
    .await?;

    let asset_ids: Vec<i64> = assets.iter().map(|a| a.id).collect();

    let all_txs = if asset_ids.is_empty() {
        vec![]
    } else {
        // Built by hand because the id list is variable-length, so it is one of the
        // two places in this crate that a statement is not a literal — and the only
        // one where the placeholders are numbered rather than written.
        let placeholders: Vec<String> =
            (1..=asset_ids.len()).map(|n| format!("${n}")).collect();
        // macro-exempt: dynamic placeholder list (the IN (...) arity is runtime)
        // `ORDER BY id` for the reason on `fetch_assets_for_portfolio`: without it the
        // same-day ties in this list are whatever the planner decided, and an updated
        // transaction moves.
        let sql = format!(
            "SELECT t.id, t.asset_id, t.type, t.quantity, t.price, t.fee, t.date, \
                    t.provenance_portfolio_id, p.name AS provenance_portfolio_name \
             FROM transactions t \
             JOIN portfolios p ON p.id = t.provenance_portfolio_id \
             WHERE t.asset_id IN ({}) ORDER BY t.id",
            placeholders.join(",")
        );
        let mut query = sqlx::query_as::<_, DbTransaction>(&sql);
        for id in &asset_ids {
            query = query.bind(id);
        }
        query.fetch_all(pool).await?
    };

    let mut txs_by_asset: HashMap<i64, Vec<TransactionOut>> = HashMap::new();
    for tx in all_txs {
        txs_by_asset
            .entry(tx.asset_id)
            .or_default()
            .push(TransactionOut {
                id: tx.id,
                asset_id: tx.asset_id,
                r#type: tx.r#type,
                quantity: crate::db_types::str_to_decimal(&tx.quantity),
                price: crate::db_types::str_to_decimal(&tx.price),
                fee: crate::db_types::str_to_decimal(&tx.fee),
                date: tx.date,
                provenance_portfolio_id: tx.provenance_portfolio_id,
                provenance_portfolio_name: tx.provenance_portfolio_name,
            });
    }

    let out = assets.into_iter().map(|a| AssetOut {
        id: a.id,
        portfolio_id: a.portfolio_id,
        symbol: a.symbol,
        name: a.name,
        asset_type: a.asset_type,
        sector: a.sector,
        currency: a.currency,
        isin: a.isin,
        exchange: a.exchange,
        transactions: txs_by_asset.remove(&a.id).unwrap_or_default(),
        warnings: vec![],
    }).collect();

    Ok(out)
}

#[utoipa::path(
    get,
    path = "/api/portfolios/",
    responses(
        (status = 200, description = "List of portfolios", body = [PortfolioOut])
    )
)]
#[get("/")]
pub async fn list_portfolios(
    user: AuthedUser,
    pool: &State<DbPool>) -> Result<Json<Vec<PortfolioOut>>, Status> {
    // Both queries are scoped. Filtering only the portfolios would still return
    // every other user's asset rows, because the assets query had no filter at
    // all and the handler groups them by portfolio_id afterwards. Both are ordered by
    // `id` for the reason on `fetch_assets_for_portfolio`: the dashboard's list is the
    // one an edit would otherwise reshuffle.
    let portfolios = sqlx::query_as!(
        DbPortfolio,
        "SELECT id, name, description, currency, base_currency FROM portfolios WHERE owner_id = $1 ORDER BY id",
        user.id
    )
    .fetch_all(pool.inner())
    .await
    .map_err(|_| Status::InternalServerError)?;

    let all_assets = sqlx::query_as!(
        DbAsset,
        "SELECT * FROM assets WHERE portfolio_id IN (SELECT id FROM portfolios WHERE owner_id = $1) ORDER BY id",
        user.id
    )
    .fetch_all(pool.inner())
    .await
    .map_err(|_| Status::InternalServerError)?;

    let mut by_portfolio: HashMap<i64, Vec<AssetOut>> = all_assets
        .into_iter()
        .map(|a| AssetOut {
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
            warnings: vec![],
        })
        .fold(HashMap::new(), |mut map, asset| {
            map.entry(asset.portfolio_id).or_default().push(asset);
            map
        });

    // One grouped query for every portfolio, so the dashboard's staleness badges do
    // not cost a query per row.
    let ages = split_sync_ages(pool.inner()).await
        .map_err(|_| Status::InternalServerError)?;

    let out = portfolios.into_iter().map(|p| PortfolioOut {
        id: p.id,
        name: p.name,
        description: p.description,
        currency: p.currency,
        base_currency: p.base_currency,
        assets: by_portfolio.remove(&p.id).unwrap_or_default(),
        splits_last_synced_at: ages.get(&p.id).cloned().flatten(),
    }).collect();

    Ok(Json(out))
}

#[utoipa::path(
    get,
    path = "/api/portfolios/<id>",
    responses(
        (status = 200, description = "Portfolio found", body = PortfolioOut),
        (status = 404, description = "Portfolio not found")
    )
)]
#[get("/<id>")]
pub async fn get_portfolio(user: AuthedUser, id: i64, pool: &State<DbPool>) -> Result<Json<PortfolioOut>, Status> {
    require(pool.inner(), user.id, id, Access::Viewer).await?;

    // Kept deliberately: `require` answers whether the caller may touch this id and
    // never returns the row, so the read below is the response body, not a check.
    let p = sqlx::query_as!(
        DbPortfolio,
        "SELECT id, name, description, currency, base_currency FROM portfolios WHERE id = $1",
        id
    )
    .fetch_optional(pool.inner())
    .await
    .map_err(|_| Status::InternalServerError)?;

    match p {
        Some(p) => {
            let assets = fetch_assets_for_portfolio(pool.inner(), p.id).await
                .map_err(|_| Status::InternalServerError)?;
            Ok(Json(PortfolioOut {
                id: p.id,
                name: p.name,
                description: p.description,
                currency: p.currency,
                base_currency: p.base_currency,
                assets,
                splits_last_synced_at: split_sync_age(pool.inner(), p.id).await
                    .map_err(|_| Status::InternalServerError)?,
            }))
        },
        None => Err(Status::NotFound),
    }
}

#[utoipa::path(
    patch,
    path = "/api/portfolios/<id>",
    responses(
        (status = 200, description = "Portfolio updated", body = PortfolioOut),
        (status = 404, description = "Portfolio not found")
    )
)]
#[patch("/<id>", data = "<update>")]
pub async fn update_portfolio(
    user: AuthedUser,
    id: i64,
    pool: &State<DbPool>,
    update: Json<PortfolioUpdate>
) -> Result<Json<PortfolioOut>, Status> {
    require(pool.inner(), user.id, id, Access::Owner).await?;

    let new_currency = &update.currency;

    sqlx::query!(
        "UPDATE portfolios SET currency = $1, base_currency = $2 WHERE id = $3",
        new_currency,
        new_currency,
        id
    )
    .execute(pool.inner())
    .await
    .map_err(|_| Status::InternalServerError)?;

    let p = sqlx::query_as!(
        DbPortfolio,
        "SELECT id, name, description, currency, base_currency FROM portfolios WHERE id = $1",
        id
    )
    .fetch_optional(pool.inner())
    .await
    .map_err(|_| Status::InternalServerError)?;

    match p {
        Some(p) => {
            let assets = fetch_assets_for_portfolio(pool.inner(), p.id).await
                .map_err(|_| Status::InternalServerError)?;
            Ok(Json(PortfolioOut {
                id: p.id,
                name: p.name,
                description: p.description,
                currency: p.currency,
                base_currency: p.base_currency,
                assets,
                splits_last_synced_at: split_sync_age(pool.inner(), p.id).await
                    .map_err(|_| Status::InternalServerError)?,
            }))
        },
        None => Err(Status::NotFound),
    }
}

fn is_provenance_fk(error: &sqlx::Error) -> bool {
    // Postgres uses 23001 for ON DELETE RESTRICT and 23503 for the usual FK
    // violation.  The constraint name is the discriminator that keeps an assets
    // FK race out of this branch.
    matches!(error, sqlx::Error::Database(db)
        if matches!(db.code().as_deref(), Some("23001") | Some("23503"))
            && db.constraint() == Some("transactions_provenance_portfolio_id_fkey"))
}

fn is_assets_fk(error: &sqlx::Error) -> bool {
    // Mirrors `is_provenance_fk`: the constraint name distinguishes an assets-FK
    // race (a concurrent asset insert into the portfolio between the count and the
    // DELETE) from any other foreign-key failure.
    matches!(error, sqlx::Error::Database(db)
        if db.code().as_deref() == Some("23503")
            && db.constraint() == Some("assets_portfolio_id_fkey"))
}

fn provenance_conflict(name: &str, count: i64) -> ApiFailure {
    ApiFailure::new(
        Status::Conflict,
        "portfolio_provenance_references",
        format!("Cannot delete portfolio “{name}”: {count} transaction(s) still list it as their provenance portfolio."),
        Some(count),
    )
}

/// Re-read the portfolio name after a FK violation during DELETE. Used by both
/// the provenance-FK and assets-FK race handlers, which need the name for their
/// conflict response. Returns 404 if the portfolio vanished.
async fn re_read_portfolio_name(pool: &DbPool, id: i64) -> Result<String, ApiFailure> {
    sqlx::query_scalar!("SELECT name FROM portfolios WHERE id = $1", id)
        .fetch_optional(pool)
        .await
        .map_err(|_| ApiFailure::internal("could not re-read portfolio"))?
        .ok_or_else(|| ApiFailure::not_found("portfolio not found"))
}

#[utoipa::path(
    delete,
    path = "/api/portfolios/<id>",
    responses(
        (status = 204, description = "Portfolio deleted"),
        (status = 404, description = "Portfolio not found", body = ApiError),
        (status = 409, description = "portfolio_has_assets or portfolio_provenance_references", body = ApiError),
        (status = 500, description = "Database failure", body = ApiError)
    )
)]
#[delete("/<id>")]
pub async fn delete_portfolio(user: AuthedUser, id: i64, pool: &State<DbPool>) -> Result<Status, ApiFailure> {
    // Before either conflict check: otherwise a non-owner could tell "exists and is
    // empty" (409) from "does not exist" (404) and use the difference as an
    // existence oracle.
    require(pool.inner(), user.id, id, Access::Owner)
        .await
        .map_err(ApiFailure::from_status)?;

    let portfolio = sqlx::query_as!(
        DbPortfolio,
        "SELECT id, name, description, currency, base_currency FROM portfolios WHERE id = $1",
        id
    )
    .fetch_optional(pool.inner())
    .await
    .map_err(|_| ApiFailure::internal("could not read portfolio"))?;

    let name = match portfolio {
        Some(portfolio) => portfolio.name,
        None => return Err(ApiFailure::not_found("portfolio not found")),
    };

    // Provenance is checked first.  A portfolio can have both an asset and historical
    // transactions whose provenance names it; the more specific conflict must win.
    let provenance_count: i64 = sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "count!" FROM transactions WHERE provenance_portfolio_id = $1"#,
        id
    )
    .fetch_one(pool.inner())
    .await
    .map_err(|_| ApiFailure::internal("could not count provenance references"))?;
    if provenance_count > 0 {
        return Err(provenance_conflict(&name, provenance_count));
    }

    // `AS "count!"` is the nullability override again; `COUNT(*)` alone is described
    // nullable, which would type the scalar as `Option<i64>` and turn the old decode
    // error on a NULL into a silent `None`.
    let asset_count: i64 = sqlx::query_scalar!(
        r#"SELECT COUNT(*) AS "count!" FROM assets WHERE portfolio_id = $1"#,
        id
    )
    .fetch_one(pool.inner())
    .await
    .map_err(|_| ApiFailure::internal("could not count assets"))?;

    if asset_count > 0 {
        return Err(ApiFailure::new(
            Status::Conflict,
            "portfolio_has_assets",
            format!("Cannot delete portfolio “{name}”: it still contains assets."),
            None,
        ));
    }

    let res = match sqlx::query!("DELETE FROM portfolios WHERE id = $1", id)
        .execute(pool.inner())
        .await
    {
        Ok(res) => res,
        Err(error) if is_provenance_fk(&error) => {
            // A transaction can acquire this provenance between the count and DELETE.
            // Re-read both values for the response; never mistake an assets FK race for
            // this constraint.
            let name = re_read_portfolio_name(pool.inner(), id).await?;
            let count: i64 = sqlx::query_scalar!(
                r#"SELECT COUNT(*) AS "count!" FROM transactions WHERE provenance_portfolio_id = $1"#,
                id
            )
            .fetch_one(pool.inner())
            .await
            .map_err(|_| ApiFailure::internal("could not count provenance references"))?;
            return Err(provenance_conflict(&name, count));
        }
        Err(error) if is_assets_fk(&error) => {
            // An asset can be inserted into the portfolio between the count and DELETE.
            // Re-read the name for the response.
            let name = re_read_portfolio_name(pool.inner(), id).await?;
            return Err(ApiFailure::new(
                Status::Conflict,
                "portfolio_has_assets",
                format!("Cannot delete portfolio “{name}”: it still contains assets."),
                None,
            ));
        }
        Err(_) => return Err(ApiFailure::internal("could not delete portfolio")),
    };

    if res.rows_affected() == 0 {
        return Err(ApiFailure::not_found("portfolio not found"));
    }

    Ok(Status::NoContent)
}

#[utoipa::path(
    post,
    path = "/api/portfolios/<source_portfolio_id>/assets/<asset_id>/move",
    request_body = MoveAssetRequest,
    responses(
        (status = 200, description = "Asset moved", body = MoveAssetResponse),
        (status = 400, description = "Same portfolio", body = ApiError),
        (status = 404, description = "Source or destination not found", body = ApiError),
        (status = 409, description = "Identity or split conflict / concurrent change", body = ApiError),
        (status = 422, description = "Invalid body or collision_survivor", body = ApiError),
        (status = 503, description = "Retryable database contention", body = ApiError),
        (status = 500, description = "Database failure", body = ApiError)
    )
)]
#[post("/<source_portfolio_id>/assets/<asset_id>/move", data = "<body>")]
pub async fn move_asset(
    user: AuthedUser,
    source_portfolio_id: i64,
    asset_id: i64,
    pool: &State<DbPool>,
    body: MoveBody,
) -> Result<Json<MoveAssetResponse>, ApiFailure> {
    // Authorization first: a non-owner gets 404 regardless of body shape, so the
    // body parser is never an existence oracle.
    require_asset_in(
        pool.inner(),
        user.id,
        source_portfolio_id,
        asset_id,
        Access::Owner,
    )
    .await
    .map_err(ApiFailure::from_status)?;

    let request = match body {
        MoveBody::Valid(req) => req,
        MoveBody::InvalidCollisionSurvivor => {
            return Err(ApiFailure::unprocessable(
                "invalid_collision_survivor",
                "collision_survivor must be \"destination\" or \"source\"",
            ));
        }
        MoveBody::Malformed => {
            return Err(ApiFailure::unprocessable(
                "invalid_body",
                "the move body is not valid JSON",
            ));
        }
    };

    require(
        pool.inner(),
        user.id,
        request.destination_portfolio_id,
        Access::Owner,
    )
    .await
    .map_err(ApiFailure::from_status)?;

    crate::services::move_assets::move_asset(
        pool.inner(),
        user.id,
        source_portfolio_id,
        asset_id,
        &request,
    )
    .await
    .map(Json)
    .map_err(ApiFailure::from_move_error)
}

#[cfg(test)]
mod delete_fk_tests {
    use super::*;

    #[tokio::test]
    async fn provenance_fk_classification_does_not_capture_the_assets_fk() {
        let pool = crate::test_db::test_pool("portfolio_delete_fk_classification").await;
        let origin: i64 = sqlx::query_scalar(
            "INSERT INTO portfolios (name, currency, base_currency) VALUES ('Origin', 'USD', 'USD') RETURNING id",
        )
        .fetch_one(&pool).await.unwrap();
        let holder: i64 = sqlx::query_scalar(
            "INSERT INTO portfolios (name, currency, base_currency) VALUES ('Holder', 'USD', 'USD') RETURNING id",
        )
        .fetch_one(&pool).await.unwrap();
        let asset: i64 = sqlx::query_scalar(
            "INSERT INTO assets (portfolio_id, symbol, name, asset_type, currency) VALUES ($1, 'VTI', 'Vanguard', 'STOCK', 'USD') RETURNING id",
        )
        .bind(holder).fetch_one(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO transactions (asset_id, type, quantity, price, fee, date, provenance_portfolio_id) VALUES ($1, 'BUY', '1', '100', '0', '2024-01-01', $2)",
        )
        .bind(asset).bind(origin).execute(&pool).await.unwrap();

        let asset_error = sqlx::query("DELETE FROM portfolios WHERE id = $1")
            .bind(holder).execute(&pool).await.unwrap_err();
        assert!(!is_provenance_fk(&asset_error), "assets FK must not be provenance: {asset_error}");

        let provenance_error = sqlx::query("DELETE FROM portfolios WHERE id = $1")
            .bind(origin).execute(&pool).await.unwrap_err();
        assert!(is_provenance_fk(&provenance_error), "provenance FK was not recognized: {provenance_error}");
    }
}
