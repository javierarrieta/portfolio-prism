use rocket::{State, serde::json::Json, http::{ContentType, Status}};
use rocket::request::Request;
use rocket::response::{Responder, Response};
use crate::db::DbPool;
use std::io::Cursor;
use std::time::{Duration, Instant};
use chrono::{NaiveDate, Utc};
use crate::models::{Portfolio, Asset, Transaction};
use crate::services::currency_service::{
    prices_from_db, select_rate, stored_window_is_fresh, CurrencyService, PricingError,
    FX_LOOKBACK_DAYS,
};
use crate::engines::tax_engine::TaxLotEngine;
use crate::report_csv;
use crate::schemas::{
    AssetTotals, ErrorBody, MissingRate, PriceSource, ReportContext, ReportResponse, ReportRow,
    ReportTotals, RowKind, SellPnlResponse, SyncSplitFailure, SyncSplitsOut,
};
use crate::engines::stats_engine::StatsEngine;
use rust_decimal::Decimal;
use anyhow::Result;
use crate::access::{require, require_transaction, Access};
use crate::auth::guard::AuthedUser;

/// The tax summary, or — with `from` and/or `to` — the dated tax report.
///
/// Same route, same access level, two shapes. Without a window the response is the
/// summary object this endpoint has always returned, which carries `assets` with the
/// open lots the Holdings tab renders; it is not described here, and its shape is
/// deliberately unchanged (the printable statement and `PortfolioDetail` both read it).
/// With a window the response is `ReportResponse`.
///
/// No `params(...)` block, deliberately: the parameters come from the handler's own
/// arguments, which is why `strategy`, `threshold_days`, `from`, `to`, `kinds` and `format`
/// are all in the committed document without one. `?kinds=` (dated requests only) selects
/// which row kinds the report answers with, comma-separated, from `SOLD_LOT`, `OPEN_LOT`
/// and `UNMATCHED`; absent means the realized kinds (`SOLD_LOT,UNMATCHED`), because an
/// open lot is not a closed position and a tax report is about closed positions unless its
/// caller says otherwise. The selection is echoed in `context.kinds`, and it moves no
/// server-computed total — but the two figures that need a market mark (`market_value`,
/// `unrealized_at_end`) are null unless `OPEN_LOT` was asked for, and a selection without it
/// resolves no close at all. `?format=csv` (dated requests only) answers
/// the same bytes the JSON payload carries, as a server-generated file: the CSV is a
/// projection of `ReportResponse`, so no number in it is re-derived. It is described here
/// rather than as a second content type for status 200, which utoipa's response map —
/// keyed by status — cannot express.
#[utoipa::path(
    get,
    path = "/api/portfolios/<id>/tax-summary",
    responses(
        (status = 200, description = "Dated tax report when a window is given; the legacy summary object otherwise", body = ReportResponse),
        (status = 404, description = "Portfolio not found", body = ErrorBody),
        (status = 422, description = "Invalid window, or a price or rate does not exist at or before the window end", body = ErrorBody),
        (status = 503, description = "A pricing provider is unreachable, or the report exceeded its elapsed deadline", body = ErrorBody)
    )
)]
#[allow(clippy::too_many_arguments)]
#[get("/<id>/tax-summary?<strategy>&<threshold_days>&<from>&<to>&<kinds>&<format>")]
pub async fn get_portfolio_tax_summary(
    user: AuthedUser,
    id: i64,
    pool: &State<DbPool>,
    currency_service: &State<std::sync::Arc<CurrencyService>>,
    strategy: Option<String>,
    threshold_days: Option<i64>,
    from: Option<String>,
    to: Option<String>,
    kinds: Option<String>,
    format: Option<String>,
) -> Result<TaxSummaryResponse, ReportError> {
    // First statement in the body on purpose. Note that Rule B of `check_access_gate.sh`
    // no longer sees this handler's portfolio lookup at all -- it moved into
    // `load_portfolio`, past the awk block's column-0 `}` terminator -- so the ordering
    // rule is vacuous here and this call is what actually gates the route. The real check
    // is `tests/isolation_test.rs`, which exercises the dated variant end to end.
    require(pool.inner(), user.id, id, Access::Viewer)
        .await
        .map_err(ReportError::from_status)?;

    let pool = pool.inner();
    let today = Utc::now().date_naive();
    let window = parse_window(from.as_deref(), to.as_deref(), today)?;
    let csv = parse_format(format.as_deref(), window.is_some())?;
    let kinds = parse_kinds(kinds.as_deref(), window.is_some())?;

    // Strict on the dated path, permissive on the undated one (decision D6).
    let strategy_val = match &window {
        Some(_) => strict_strategy(strategy.as_deref())?,
        None => normalize_strategy(strategy.as_deref()),
    };
    let threshold_val = threshold_days.unwrap_or(30);
    if window.is_some() && threshold_val < 0 {
        return Err(ReportError::validation("threshold_days", "must not be negative"));
    }

    let portfolio = load_portfolio(pool, id).await?;
    let assets = load_assets(pool, id).await?;

    match window {
        Some(window) => {
            let report = build_tax_report(
                pool, currency_service.inner(), &portfolio, &assets,
                &strategy_val, threshold_val, &window, &kinds, REPORT_DEADLINE,
            )
            .await?;
            if csv {
                // `inception` when `requested_from` is None — the portfolio has no
                // transaction at or before the window end. The filename names the window
                // the file actually covers, not the parameters as typed.
                let filename = format!(
                    "tax-report-{}-{}-{}.csv",
                    report.context.portfolio_id,
                    report.context.requested_from.map(|d| d.to_string()).unwrap_or_else(|| "inception".to_string()),
                    report.context.requested_to,
                );
                Ok(TaxSummaryResponse::Csv { body: report_csv::render(&report), filename })
            } else {
                Ok(TaxSummaryResponse::Report(Json(report)))
            }
        }
        None => {
            let summary = undated_summary(pool, currency_service.inner(), &portfolio, &assets, &strategy_val, threshold_val).await?;
            Ok(TaxSummaryResponse::Legacy(Json(summary)))
        }
    }
}

pub(crate) async fn load_portfolio(pool: &DbPool, id: i64) -> Result<Portfolio, ReportError> {
    // Column list, not `SELECT *`: `owner_id` is an authorization column and is not a
    // field of `models::Portfolio`.
    sqlx::query_as!(
        Portfolio,
        "SELECT id, name, description, currency, base_currency FROM portfolios WHERE id = $1",
        id
    )
    .fetch_optional(pool)
    .await
    .map_err(|e| ReportError::internal(e.to_string()))?
    .ok_or_else(ReportError::not_found)
}

pub(crate) async fn load_assets(pool: &DbPool, portfolio_id: i64) -> Result<Vec<Asset>, ReportError> {
    // `ORDER BY id` so a report lists assets in the order they were created, as the
    // file-backed build did; see the note on `portfolios::fetch_assets_for_portfolio`.
    sqlx::query_as!(Asset, "SELECT * FROM assets WHERE portfolio_id = $1 ORDER BY id", portfolio_id)
        .fetch_all(pool)
        .await
        .map_err(|e| ReportError::internal(e.to_string()))
}

/// The undated response, moved verbatim out of the handler: same numbers, same shape,
/// same keys, including the empty-portfolio early return and the splits sync this
/// endpoint has always performed before reading. The dated path deliberately does not
/// sync splits (issue #50). `strategy` is the normalized value the handler chose, so
/// this response can never name a matching method the engine did not use.
pub(crate) async fn undated_summary(
    pool: &DbPool,
    currency_service: &CurrencyService,
    portfolio: &Portfolio,
    assets: &[Asset],
    strategy: &str,
    threshold_days: i64,
) -> Result<serde_json::Value, ReportError> {
    if assets.is_empty() {
        return Ok(serde_json::json!({
            "assets": [],
            "total_portfolio_value": "0",
            "total_realized_pnl": "0",
            "total_unrealized_pnl": "0"
        }));
    }

    let mut asset_summaries = Vec::new();
    let mut total_value = Decimal::ZERO;
    let mut total_realized = Decimal::ZERO;
    let mut total_unrealized = Decimal::ZERO;

    for asset in assets {
        // No split sync here (#50) — see the note in `get_portfolio_performance`. This
        // path is what `App.tsx` hits on every portfolio open, so leaving the write
        // here would have kept the whole problem while a new endpoint looked tidy.

        let transactions = sqlx::query_as!(
            Transaction,
            "SELECT t.id, t.asset_id, t.type, t.quantity, t.price, t.fee, t.date,
                    t.provenance_portfolio_id, p.name AS provenance_portfolio_name
             FROM transactions t
             JOIN portfolios p ON p.id = t.provenance_portfolio_id
             WHERE t.asset_id = $1 ORDER BY t.id",
            asset.id
        )
        .fetch_all(pool)
        .await
        .map_err(|e| ReportError::internal(e.to_string()))?;

        // §5.4's fallback: the provider's spelling of the instrument when one is resolved,
        // the label otherwise. Absence of a resolution is a cache miss, not a failure — it is
        // the ordinary state of every CSV-imported asset until slice 2 gives one an ISIN.
        // One element, because this loop already reads this asset's transactions and its
        // price one asset at a time; the batched read is where the loop is otherwise query-free
        // (`build_tax_report`, `sync_portfolio_splits`).
        let provider_symbols =
            crate::services::identity::provider_symbols_for(pool, &[asset.id]).await;
        let price_symbol = provider_symbols
            .get(&asset.id)
            .map(String::as_str)
            .unwrap_or(&asset.symbol);

        // A pricing failure is still exactly what it was on this path: a zero, and a 200
        // response. This endpoint is undated, so the type change must not move a number
        // here; a dated report is where an `Err` becomes an error instead.
        let current_price = match currency_service
            .get_price(asset.id, price_symbol, asset.isin.as_deref(), pool)
            .await
        {
            Ok(price) => price,
            Err(e) => {
                eprintln!("WARN: no price for {}: {}", asset.symbol, e);
                Decimal::ZERO
            }
        };

        let summary = TaxLotEngine::calculate_lots(
            &asset.symbol,
            &asset.asset_type,
            &transactions,
            current_price,
            &asset.currency,
            &portfolio.base_currency,
            currency_service,
            strategy,
            threshold_days,
            pool,
        )
        .await
        .map_err(|e| ReportError::internal(e.to_string()))?;

        total_value += summary.market_value;
        total_realized += summary.realized_pnl;
        total_unrealized += summary.unrealized_pnl;
        asset_summaries.push(summary);
    }

    Ok(serde_json::json!({
        "assets": asset_summaries,
        "total_portfolio_value": total_value.to_string(),
        "total_realized_pnl": total_realized.to_string(),
        "total_unrealized_pnl": total_unrealized.to_string(),
        "strategy": strategy,
        "threshold_days": threshold_days,
        "currency": portfolio.base_currency.clone(),
    }))
}

/// The explicit split-sync action that replaces the sync these read paths used to do
/// silently (#50).
///
/// A POST, not a GET, because it writes: it fetches from the provider and inserts
/// `SPLIT` transactions. That is what gives a provider outage somewhere to be reported
/// — as a 503 with a retry hint, rather than as a 200 whose numbers are quietly
/// pre-split.
///
/// The per-asset throttle from #38 still applies, so this is cheap to call: an asset
/// synced within the window and whose history is still covered costs one indexed read,
/// not a provider round trip.
#[utoipa::path(
    post,
    path = "/api/portfolios/<id>/sync-splits",
    request_body = (),
    responses(
        (status = 200, description = "Synced; per-asset failures listed in the body", body = SyncSplitsOut),
        (status = 404, description = "Portfolio not found", body = ErrorBody),
        (status = 503, description = "Every asset failed to sync — a provider outage", body = ErrorBody)
    )
)]
#[post("/<id>/sync-splits")]
pub async fn sync_portfolio_splits(
    user: AuthedUser,
    id: i64,
    pool: &State<DbPool>,
    currency_service: &State<std::sync::Arc<CurrencyService>>,
) -> Result<Json<SyncSplitsOut>, ReportError> {
    // Editor, not Viewer: this writes rows that change cost basis.
    require(pool.inner(), user.id, id, Access::Editor)
        .await
        .map_err(ReportError::from_status)?;

    let pool = pool.inner();
    let assets = load_assets(pool, id).await?;

    // The provider spelling when one is resolved, the label otherwise (§5.4). One read for
    // the whole portfolio, before the loop: a per-asset read here would be an N+1 over a
    // portfolio the caller can have arbitrarily many assets in.
    let ids: Vec<i64> = assets.iter().map(|a| a.id).collect();
    let provider_symbols = crate::services::identity::provider_symbols_for(pool, &ids).await;

    let mut out = SyncSplitsOut {
        assets_checked: assets.len(),
        ..Default::default()
    };
    for asset in &assets {
        // Absence is a cache miss, not a failure: fall back to the label.
        let split_symbol = provider_symbols
            .get(&asset.id)
            .map(String::as_str)
            .unwrap_or(&asset.symbol);
        match currency_service.sync_splits_for_asset(split_symbol, asset.id, pool).await {
            Ok(n) => out.splits_inserted += n,
            Err(e) => out.failures.push(SyncSplitFailure {
                asset_id: asset.id,
                symbol: asset.symbol.clone(),
                error: e.to_string(),
            }),
        }
    }

    // All-of-them failing is not a partial result, it is an outage, and answering 200
    // with a list of failures would let a caller treat "nothing happened" as success.
    // None-of-them-failing-with-zero-assets is a real 200: an empty portfolio has
    // nothing to sync.
    if !out.failures.is_empty() && out.failures.len() == out.assets_checked {
        let first = &out.failures[0].error;
        return Err(ReportError::provider(format!(
            "all {} asset(s) failed to sync; first error: {}",
            out.assets_checked, first
        )));
    }

    Ok(Json(out))
}

#[utoipa::path(
    get,
    path = "/api/portfolios/<id>/performance",
    responses(
        (status = 200, description = "Performance data retrieved", body = serde_json::Value),
        (status = 404, description = "Portfolio not found")
    )
)]
#[get("/<id>/performance")]
pub async fn get_portfolio_performance(
    user: AuthedUser,
    id: i64,
    pool: &State<DbPool>,
    currency_service: &State<std::sync::Arc<CurrencyService>>,
) -> Result<Json<serde_json::Value>, Status> {
    // Before the `WHERE asset_id IN (SELECT id FROM assets WHERE portfolio_id = $1)`
    // subquery: that shape is invisible to the gate script's grep, so this call is
    // the only thing keeping it honest.
    require(pool.inner(), user.id, id, Access::Viewer).await?;

    let portfolio = sqlx::query_as!(
        Portfolio,
        "SELECT id, name, description, currency, base_currency FROM portfolios WHERE id = $1",
        id
    )
    .fetch_optional(pool.inner())
    .await
    .map_err(|_| Status::InternalServerError)?
    .ok_or(Status::NotFound)?;

    let assets = sqlx::query_as!(Asset, "SELECT * FROM assets WHERE portfolio_id = $1 ORDER BY id", id)
        .fetch_all(pool.inner())
        .await
        .map_err(|_| Status::InternalServerError)?;

    // No split sync here (#50). This is a GET, and a GET that writes cannot be
    // reasoned about: it made a page view a mutation, it gave a provider outage no
    // status code of its own, and its dedupe raced. Splits are synced by
    // `POST /api/portfolios/<id>/sync-splits`, which the UI calls explicitly and which
    // reports what it did.

    let transactions = sqlx::query_as!(
        Transaction,
        "SELECT t.id, t.asset_id, t.type, t.quantity, t.price, t.fee, t.date,
                t.provenance_portfolio_id, p.name AS provenance_portfolio_name
         FROM transactions t
         JOIN portfolios p ON p.id = t.provenance_portfolio_id
         WHERE t.asset_id IN (SELECT id FROM assets WHERE portfolio_id = $1) ORDER BY t.id",
        id
    )
    .fetch_all(pool.inner())
    .await
    .map_err(|_| Status::InternalServerError)?;

    let perf = StatsEngine::calculate_portfolio_performance(
        pool.inner(),
        &assets,
        &transactions,
        &portfolio.base_currency,
        currency_service
    ).await.map_err(|_| Status::InternalServerError)?;

    Ok(Json(perf))
}

#[utoipa::path(
    get,
    path = "/api/transactions/<id>/pnl",
    params(
        ("id" = i64, Path, description = "Sell transaction id"),
        ("strategy" = Option<String>, Query, description = "FIFO, LIFO or HYBRID (default FIFO)"),
        ("threshold_days" = Option<i64>, Query, description = "HYBRID short-term threshold (default 30)")
    ),
    responses(
        (status = 200, description = "Realized P&L breakdown for the sell", body = SellPnlResponse),
        (status = 400, description = "Transaction is not a SELL"),
        (status = 404, description = "Transaction not found")
    )
)]
#[get("/transactions/<id>/pnl?<strategy>&<threshold_days>")]
pub async fn get_transaction_sell_pnl(
    user: AuthedUser,
    id: i64,
    pool: &State<DbPool>,
    currency_service: &State<std::sync::Arc<CurrencyService>>,
    strategy: Option<String>,
    threshold_days: Option<i64>,
) -> Result<Json<SellPnlResponse>, Status> {
    require_transaction(pool.inner(), user.id, id, Access::Viewer).await?;

    // The three lookups below (transaction -> asset -> portfolio) stay: they are the
    // response's data source, not the authorization decision.
    let tx = sqlx::query_as!(
        Transaction,
        "SELECT t.id, t.asset_id, t.type, t.quantity, t.price, t.fee, t.date,
                t.provenance_portfolio_id, p.name AS provenance_portfolio_name
         FROM transactions t
         JOIN portfolios p ON p.id = t.provenance_portfolio_id
         WHERE t.id = $1",
        id
    )
    .fetch_optional(pool.inner())
        .await
        .map_err(|_| Status::InternalServerError)?
        .ok_or(Status::NotFound)?;

    if tx.r#type.to_uppercase() != "SELL" {
        return Err(Status::BadRequest);
    }

    // The base currency comes from the portfolio that owns the asset, never from
    // a path parameter, so this answer cannot disagree with the portfolio on screen.
    let asset = sqlx::query_as!(Asset, "SELECT * FROM assets WHERE id = $1", tx.asset_id)
        .fetch_optional(pool.inner())
        .await
        .map_err(|_| Status::InternalServerError)?
        .ok_or(Status::NotFound)?;

    let portfolio = sqlx::query_as!(
        Portfolio,
        "SELECT id, name, description, currency, base_currency FROM portfolios WHERE id = $1",
        asset.portfolio_id
    )
    .fetch_optional(pool.inner())
    .await
    .map_err(|_| Status::InternalServerError)?
    .ok_or(Status::NotFound)?;

    // Normalized once, then used for both the engine call and the response, so
    // the modal can never name a matching method the engine did not use.
    let strategy_val = match strategy.unwrap_or_default().to_uppercase().as_str() {
        "LIFO" => "LIFO".to_string(),
        "HYBRID" => "HYBRID".to_string(),
        _ => "FIFO".to_string(),
    };
    let threshold_val = threshold_days.unwrap_or(30);
    // Case-insensitive, deliberately, to match the two places that actually decide whether a
    // conversion is needed: `get_rate` uppercases both sides before comparing, and
    // `replay_at` compares with `eq_ignore_ascii_case`. A case-sensitive `!=`
    // here takes the FX branch for an asset stored `usd` in a `USD` portfolio, demands a
    // `USDUSD=X` series that does not exist, and refuses with 422/503 a report the undated
    // path serves without complaint.
    let fx_applied = !asset.currency.eq_ignore_ascii_case(&portfolio.base_currency);

    // Read-only on purpose -- see the review record for this feature. The two other
    // analytics endpoints insert auto-detected SPLIT rows before reading; this one
    // agrees with them because fetchPortfolioData loads tax-summary before the
    // ledger tab is reachable, which pins the ordering. Pinned by
    // test_sell_pnl_sums_to_tax_summary_realized_pnl.
    //
    // Same query and same scope as get_portfolio_tax_summary.
    let transactions = sqlx::query_as!(
        Transaction,
        "SELECT t.id, t.asset_id, t.type, t.quantity, t.price, t.fee, t.date,
                t.provenance_portfolio_id, p.name AS provenance_portfolio_name
         FROM transactions t
         JOIN portfolios p ON p.id = t.provenance_portfolio_id
         WHERE t.asset_id = $1 ORDER BY t.id",
        asset.id
    )
    .fetch_all(pool.inner())
    .await
    .map_err(|_| Status::InternalServerError)?;

    let breakdown = TaxLotEngine::sell_breakdown(
        tx.id,
        &transactions,
        &asset.currency,
        &portfolio.base_currency,
        currency_service.inner(),
        &strategy_val,
        threshold_val,
        pool.inner(),
    )
    .await
    .map_err(|_| Status::InternalServerError)?
    .ok_or(Status::NotFound)?;

    // This list is already loaded, and it is scoped to exactly the asset the replay
    // consumed. The modal reads this instead of scanning whatever list the browser
    // happens to hold, which can be one fetch stale.
    //
    // Scoped to the lots this sell actually consumed, not "any split on the asset":
    // the replay only rescales lots that already exist, so a split predating every
    // matched buy adjusted nothing and the footnote would claim otherwise. A split
    // on the same date as a buy also adjusted nothing -- splits sort first on a tie.
    let earliest_buy = breakdown.matches.iter().map(|m| m.buy_date).min();
    let split_applied = match earliest_buy {
        Some(buy_floor) => transactions.iter().any(|t| {
            t.r#type.to_uppercase() == "SPLIT" && t.date > buy_floor && t.date <= tx.date
        }),
        None => false,
    };

    // Full precision, unquantised, per the review record: no field on this response
    // is rounded. The frontend renders it with toFixed(2), so the digit tail is a
    // wire concern only, and quantising here would make this field the one exception
    // to a rule the rest of the payload obeys.
    let roi = if breakdown.cost_basis > Decimal::ZERO {
        Some(breakdown.realized_pnl / breakdown.cost_basis)
    } else {
        None
    };

    Ok(Json(SellPnlResponse {
        transaction_id: tx.id,
        asset_id: asset.id,
        symbol: asset.symbol.clone(),
        asset_type: asset.asset_type.clone(),
        strategy: strategy_val,
        threshold_days: threshold_val,
        currency: portfolio.base_currency.clone(),
        asset_currency: asset.currency.clone(),
        fx_applied,
        split_applied,
        sell_date: breakdown.sell_date,
        sell_provenance_portfolio_id: breakdown.sell_provenance_portfolio_id,
        sell_provenance_portfolio_name: breakdown.sell_provenance_portfolio_name.clone(),
        sold_qty: breakdown.sold_qty,
        // As entered, in asset currency.
        price: crate::db_types::str_to_decimal(&tx.price),
        fee: crate::db_types::str_to_decimal(&tx.fee),
        proceeds: breakdown.proceeds,
        cost_basis: breakdown.cost_basis,
        realized_pnl: breakdown.realized_pnl,
        roi,
        matched_qty: breakdown.matched_qty,
        unmatched_qty: breakdown.unmatched_qty,
        matches: breakdown.matches,
    }))
}

// ---------------------------------------------------------------------------
// The dated tax report
// ---------------------------------------------------------------------------

/// Wall-clock bound on one report.
///
/// Checked between outbound calls, not between assets: one asset can cost two calls (a
/// close and a currency pair), so a check placed between assets can be followed by 66 s
/// of work — past the ingress' 60 s default, which turns the designed 503 into an HTML
/// 504 with no typed body and no `retryable`. It cannot preempt a call already in flight;
/// it refuses the next one. A cold portfolio can legitimately exceed this once and
/// succeed on retry, because the first attempt warmed the per-pair series.
pub const REPORT_DEADLINE: Duration = Duration::from_secs(20);

/// The caps on the two missing-item lists (settled value: 20 symbols, 10 pairs). The list
/// is for a human to read; a portfolio with 200 unpriced symbols needs the count, not the
/// list, and `missing_*_total` is what keeps truncation from being silent.
const MISSING_PRICES_CAP: usize = 20;
const MISSING_RATES_CAP: usize = 10;

/// The run context's splits statement. A constant in the payload rather than prose in each
/// renderer, because the CSV carries it as a cell and the file's first row is the header
/// row.
pub const SPLITS_NOTE: &str =
    "Split-adjusted history is as recorded when this report was generated; a split recorded later changes past figures.";

/// The window a dated request asks about, after defaults are applied.
pub struct ReportWindow {
    /// `None` means inception — or "the portfolio has no transaction at all".
    pub from: Option<NaiveDate>,
    pub to: NaiveDate,
}

/// Pricing failures collected across every asset, so one response can name all of them
/// instead of failing on the first (Goal 5).
///
/// `pub` so `tests/tax_report_test.rs` can pin the caps: the collection itself cannot be
/// exercised hermetically (see Step 9), and the cap is the part of that contract that can.
#[derive(Default)]
pub struct MissingItems {
    prices: Vec<String>,
    rates: Vec<MissingRate>,
}

impl MissingItems {
    pub fn new() -> Self { Self::default() }

    /// Once per symbol, in the order first seen.
    pub fn add_price(&mut self, symbol: &str) {
        if !self.prices.iter().any(|s| s == symbol) {
            self.prices.push(symbol.to_string());
        }
    }

    /// Once per pair. A missing rate is a pair, not a symbol, and `missing_rates` says so.
    pub fn add_rate(&mut self, from: &str, to: &str) {
        if !self.rates.iter().any(|r| r.from == from && r.to == to) {
            self.rates.push(MissingRate { from: from.to_string(), to: to.to_string() });
        }
    }

    pub fn is_empty(&self) -> bool { self.prices.is_empty() && self.rates.is_empty() }

    /// Totals are counted before truncation, so a client can tell a short list from a
    /// complete one.
    pub fn into_error_body(self, error: &str) -> ErrorBody {
        let prices_total = self.prices.len();
        let rates_total = self.rates.len();
        ErrorBody {
            error: error.to_string(),
            missing_prices: self.prices.into_iter().take(MISSING_PRICES_CAP).collect(),
            missing_rates: self.rates.into_iter().take(MISSING_RATES_CAP).collect(),
            missing_prices_total: prices_total,
            missing_rates_total: rates_total,
            retryable: false,
        }
    }
}

/// The route's one error type, in the style of the auth `Unavailable` responder
/// (`auth/routes.rs:33-52`): a responder, so `Result<..>` needs no conversion layer, and
/// public with public fields so a test can assert a failure it produced directly.
pub struct ReportError {
    pub status: Status,
    pub body: ErrorBody,
}

impl ReportError {
    /// A parameter the client can fix. 422, never retryable.
    pub fn validation(param: &str, detail: &str) -> Self {
        Self::plain(Status::UnprocessableEntity, format!("{param}: {detail}"), false)
    }

    /// Prices or rates that do not exist at or before the requested date. 422: asking
    /// again changes nothing.
    pub fn no_data(missing: MissingItems) -> Self {
        Self {
            status: Status::UnprocessableEntity,
            body: missing.into_error_body("no price or rate exists at or before the requested date"),
        }
    }

    /// A provider we could not ask. 503: the same request may succeed later.
    pub fn provider(detail: String) -> Self {
        Self::plain(Status::ServiceUnavailable, format!("pricing provider unavailable: {detail}"), true)
    }

    /// The elapsed deadline. Same 503 as an outage, and fail-closed: no partial payload.
    pub fn deadline() -> Self {
        Self::plain(
            Status::ServiceUnavailable,
            format!("the report exceeded its {} second deadline", REPORT_DEADLINE.as_secs()),
            true,
        )
    }

    pub fn not_found() -> Self {
        Self::plain(Status::NotFound, "portfolio not found".to_string(), false)
    }

    pub fn internal(detail: String) -> Self {
        Self::plain(Status::InternalServerError, detail, false)
    }

    /// `require` answers `NotFound` for a portfolio the caller cannot see, and
    /// `InternalServerError` when the access check itself failed (`access.rs:78-93`).
    pub fn from_status(status: Status) -> Self {
        // `==` rather than a match: Rocket's `Status` is not usable in patterns (it is a
        // non-structural struct of a code and a reason).
        if status == Status::NotFound {
            Self::not_found()
        } else {
            Self::internal(format!("access check failed: {}", status.reason().unwrap_or("unknown")))
        }
    }

    fn plain(status: Status, error: String, retryable: bool) -> Self {
        Self {
            status,
            body: ErrorBody {
                error,
                missing_prices: Vec::new(),
                missing_rates: Vec::new(),
                missing_prices_total: 0,
                missing_rates_total: 0,
                retryable,
            },
        }
    }
}

impl std::fmt::Debug for ReportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ReportError({}, {})", self.status, self.body.error)
    }
}

impl<'r> Responder<'r, 'static> for ReportError {
    fn respond_to(self, _: &'r Request<'_>) -> rocket::response::Result<'static> {
        // Infallible in practice; the fallback is a valid body rather than a second
        // failure mode.
        let body = serde_json::to_string(&self.body)
            .unwrap_or_else(|_| r#"{"error":"internal","retryable":false}"#.to_string());
        Response::build()
            .status(self.status)
            .header(ContentType::JSON)
            .sized_body(body.len(), Cursor::new(body))
            .ok()
    }
}

/// The status a pricing failure maps to. Pure so the mapping is testable without a
/// provider: `PricingError::NoData` is a fact about the world (422), and
/// `ProviderUnavailable` is a fact about this attempt (503).
pub fn pricing_failure_status(error: &PricingError) -> Status {
    match error {
        PricingError::NoData => Status::UnprocessableEntity,
        PricingError::ProviderUnavailable(_) => Status::ServiceUnavailable,
    }
}

/// The route's three shapes. The enum is hand-written rather than Rocket's `Either`: that
/// type is re-exported `#[doc(hidden)]` (`rocket-0.5.1/src/lib.rs:186`).
// The arms differ in size because one carries the legacy `Value` and another the typed
// payload. Boxing the report would change the shape the CSV arm consumes, and this value
// exists for the length of one request.
#[allow(clippy::large_enum_variant)]
pub enum TaxSummaryResponse {
    Legacy(Json<serde_json::Value>),
    Report(Json<ReportResponse>),
    /// The dated payload as a server-generated file: `render` projects `ReportResponse`,
    /// so the file's numbers are the route's numbers and nothing is re-derived here.
    Csv { body: String, filename: String },
}

impl<'r> Responder<'r, 'static> for TaxSummaryResponse {
    fn respond_to(self, request: &'r Request<'_>) -> rocket::response::Result<'static> {
        match self {
            TaxSummaryResponse::Legacy(json) => json.respond_to(request),
            TaxSummaryResponse::Report(json) => json.respond_to(request),
            TaxSummaryResponse::Csv { body, filename } => Response::build()
                .status(Status::Ok)
                // `ContentType::new` rather than a constant: Rocket has no CSV constant
                // (`rocket_http-0.5.1/src/header/content_type.rs:230`).
                .header(ContentType::new("text", "csv"))
                .raw_header("Content-Disposition", format!("attachment; filename=\"{filename}\""))
                .sized_body(body.len(), Cursor::new(body))
                .ok(),
        }
    }
}

/// The window a request asked about, or `None` for the legacy undated summary.
///
/// `None` is the whole of "no window": it is the only shape that still carries
/// `assets[].tax_lots`, `current_shares` and `total_portfolio_value`, which the printable
/// statement and `PortfolioDetail` read. `from` alone means through today and `to` alone
/// means from inception — both-or-neither was rejected because it forces every caller to
/// invent a start date, and an invented start silently changes the number.
pub(crate) fn parse_window(
    from: Option<&str>,
    to: Option<&str>,
    today: NaiveDate,
) -> Result<Option<ReportWindow>, ReportError> {
    if from.is_none() && to.is_none() {
        return Ok(None);
    }
    let (Some(from), Some(to)) = (from, to) else {
        let parsed_from = from.map(|raw| parse_date_param("from", raw)).transpose()?;
        let parsed_to = to.map(|raw| parse_date_param("to", raw)).transpose()?.unwrap_or(today);
        if let Some(from) = parsed_from {
            // Future check FIRST. With `to` absent, `parsed_to` is today, so a `from > parsed_to`
            // test would fire first and answer "must not be after `to`" to a caller that never
            // sent `to` — naming a parameter it did not supply and sending it looking for one.
            // With `to` present, `from > today` implies `to >= from > today`, so the `to`
            // future check below would have swallowed it too. Reordered, both are reachable.
            if from > today {
                return Err(ReportError::validation("from", "is in the future"));
            }
            if from > parsed_to {
                return Err(ReportError::validation("from", "must not be after `to`"));
            }
        }
        if parsed_to > today {
            return Err(ReportError::validation("to", "is in the future"));
        }
        return Ok(Some(ReportWindow { from: parsed_from, to: parsed_to }));
    };
    // Both are present: one window, validated the same way.
    let parsed_from = parse_date_param("from", from)?;
    let parsed_to = parse_date_param("to", to)?;
    if parsed_from > parsed_to {
        return Err(ReportError::validation("from", "must not be after `to`"));
    }
    if parsed_from > today {
        return Err(ReportError::validation("from", "is in the future"));
    }
    if parsed_to > today {
        return Err(ReportError::validation("to", "is in the future"));
    }
    Ok(Some(ReportWindow { from: Some(parsed_from), to: parsed_to }))
}

/// The row kinds a dated report answers with, in `RowKind::ALL` order.
///
/// Absent means `RowKind::DEFAULT`: the realized kinds. That default is the point of the
/// parameter — a tax report is about closed positions, and an open lot at the window end is
/// not one. Asking for `OPEN_LOT` by name is how a caller gets the unrealized rows; there is
/// deliberately no boolean for it, because "include open lots" would then have to grow a
/// second flag for every kind this enum gains.
///
/// Refused rather than repaired when a token is unknown or an entry is empty: a caller who
/// asked for `sold` instead of `SOLD_LOT` and got a silent subset would read a complete-
/// looking file that quietly omits the row kind they wanted. Deduplicated and reordered so
/// two spellings of one selection cannot produce two different artifacts.
///
/// Undated requests are refused for the same reason `format=csv` is: without `from`/`to` the
/// route answers the legacy summary, which has no row kinds at all, so accepting the
/// parameter would promise a selection that does not exist.
pub(crate) fn parse_kinds(raw: Option<&str>, dated: bool) -> Result<Vec<RowKind>, ReportError> {
    let Some(raw) = raw else {
        return Ok(RowKind::DEFAULT.to_vec());
    };
    if !dated {
        return Err(ReportError::validation("kinds", "`kinds` needs `from` or `to`"));
    }
    let mut requested: Vec<RowKind> = Vec::new();
    for token in raw.split(',') {
        let token = token.trim();
        if token.is_empty() {
            return Err(ReportError::validation(
                "kinds",
                "is a comma-separated list of row kinds, and an empty entry is not one; `SOLD_LOT`, `OPEN_LOT` and `UNMATCHED` are the accepted values",
            ));
        }
        match RowKind::parse(token) {
            Some(kind) => {
                if !requested.contains(&kind) {
                    requested.push(kind);
                }
            }
            None => {
                return Err(ReportError::validation(
                    "kinds",
                    &format!(
                        "`{token}` is not a row kind; `SOLD_LOT`, `OPEN_LOT` and `UNMATCHED` are the accepted values"
                    ),
                ))
            }
        }
    }
    // Canonical order, not the caller's: `kinds=OPEN_LOT,SOLD_LOT` and `kinds=SOLD_LOT,OPEN_LOT`
    // are one selection, so they must be one `context.kinds` and one byte-identical file.
    Ok(RowKind::ALL.into_iter().filter(|k| requested.contains(k)).collect())
}

/// `csv` or nothing. The default is JSON, and JSON is the documented surface: the OpenAPI
/// document describes the typed payload, and `?format=csv` is the same bytes in another
/// envelope, described in the operation's summary rather than as a second content type for
/// status 200 (which utoipa's response map, keyed by status, cannot express).
fn parse_format(format: Option<&str>, dated: bool) -> Result<bool, ReportError> {
    match format {
        None => Ok(false),
        // Both names are matched case-insensitively, and `json` is a no-op: it is what the
        // route already returns, so a client that always appends `format=json` must not be
        // refused for asking for the thing it would have got. The committed document
        // advertises `format` as a free-form string and there is deliberately no
        // `params(...)` block to attach an enum to (see this module's header note), so
        // refusing the default was the only way the mismatch could bite -- and it bit.
        Some(f) if f.eq_ignore_ascii_case("json") => Ok(false),
        Some(f) if f.eq_ignore_ascii_case("csv") && dated => Ok(true),
        Some(f) if f.eq_ignore_ascii_case("csv") => {
            Err(ReportError::validation("format", "`csv` needs `from` or `to`"))
        }
        Some(other) => Err(ReportError::validation(
            "format",
            &format!("`{other}` is not a known format; `csv` and `json` are the accepted values"),
        )),
    }
}

fn parse_date_param(param: &str, raw: &str) -> Result<NaiveDate, ReportError> {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .map_err(|_| ReportError::validation(param, "expected YYYY-MM-DD"))
}

/// Strict on the dated path: a present-but-unrecognized strategy is a 422 naming the
/// accepted values, rather than the silent fallback to FIFO that both this endpoint and
/// the single-sell route used to run. Dated-path only (decision D6).
pub(crate) fn strict_strategy(strategy: Option<&str>) -> Result<String, ReportError> {
    match strategy {
        None => Ok("FIFO".to_string()),
        Some(raw) => match raw.to_uppercase().as_str() {
            "FIFO" => Ok("FIFO".to_string()),
            "LIFO" => Ok("LIFO".to_string()),
            "HYBRID" => Ok("HYBRID".to_string()),
            other => Err(ReportError::validation(
                "strategy",
                &format!("`{other}` is not one of FIFO, LIFO, HYBRID"),
            )),
        },
    }
}

/// The undated path's rule, which is the sell-P&L route's (`analytics.rs:216-222`):
/// normalize once and use the normalized value for both the engine call and the response,
/// so the response can never name a matching method the engine did not use. It still
/// falls back to FIFO rather than rejecting: "absent parameters reproduce today's
/// behaviour" holds for an unrecognized one too.
pub(crate) fn normalize_strategy(strategy: Option<&str>) -> String {
    match strategy.unwrap_or_default().to_uppercase().as_str() {
        "LIFO" => "LIFO".to_string(),
        "HYBRID" => "HYBRID".to_string(),
        _ => "FIFO".to_string(),
    }
}

/// Why a `replay_at` call failed, shared by the two arms that run one -- the
/// resolved-close arm and the open-lot probe. They answer the first two identically;
/// only what `Rate` means for the report differs, so that arm stays at each call site.
enum ReplayFailure {
    /// The database failed. A 500.
    Database(String),
    /// We could not ask the provider. A 503.
    Provider(String),
    /// `no_rate_error` -- a plain `anyhow!` from the pricing layer with no type tag,
    /// which is "this pair has no close near that date". The only remaining case.
    Rate,
}

/// `replay_at` fails three ways and they are enumerated rather than inferred: a `sqlx`
/// error, the pricing layer's typed `ProviderUnavailable`, and the untyped `no_rate_error`.
/// Do not replace the call sites' matches with `?`: there is no
/// `From<anyhow::Error> for ReportError`, and a catch-all would turn a missing rate into a
/// whole-report 500.
fn classify_replay_failure(e: &anyhow::Error) -> ReplayFailure {
    if let Some(sq) = e.downcast_ref::<sqlx::Error>() {
        return ReplayFailure::Database(sq.to_string());
    }
    if let Some(PricingError::ProviderUnavailable(detail)) = e.downcast_ref::<PricingError>() {
        return ReplayFailure::Provider(detail.clone());
    }
    ReplayFailure::Rate
}

/// Why one asset's close could not be resolved.
enum CloseFailure {
    /// No close exists at or before the date. A 422 item, not a provider outage.
    NoData,
    /// We could not ask. A 503.
    Provider(String),
    /// The database itself failed. A 500.
    Database(String),
}

/// The close for one asset on or before `to`, with the date that actually priced it and
/// which source answered.
///
/// `asset_id` is the key and `symbol` is only what the provider is asked for: the read is
/// the asset's own history, so two spellings of one instrument (or one label held by two
/// portfolios) cannot be confused for each other.
///
/// The read order is the pricing layer's, reused rather than re-invented:
/// `stored_window_is_fresh` is the *same* predicate `get_historical_prices` applies, so
/// the route's rule and the layer's cannot drift, and
/// the provider is asked only when the stored window stops short of the requested date.
/// The one thing this adds over calling `get_historical_prices` alone is the source flag
/// Goal 4 requires: the layer returns a series, not where it came from.
async fn resolve_close(
    currency_service: &CurrencyService,
    pool: &DbPool,
    asset_id: i64,
    symbol: &str,
    to: NaiveDate,
) -> Result<(Decimal, NaiveDate, PriceSource), CloseFailure> {
    let window_start = to - chrono::Duration::days(FX_LOOKBACK_DAYS);

    let stored = prices_from_db(asset_id, window_start, to, pool)
        .await
        .map_err(|e| CloseFailure::Database(e.to_string()))?;
    let newest = stored.iter().map(|(date, _)| *date).max();
    if stored_window_is_fresh(newest, to)
        && let Some((date_used, close)) = select_rate(&stored, to, FX_LOOKBACK_DAYS)
    {
        return Ok((close, date_used, PriceSource::Database));
    }

    match currency_service
        .get_historical_prices(asset_id, symbol, window_start, to, pool)
        .await
    {
        Ok(series) => match select_rate(&series, to, FX_LOOKBACK_DAYS) {
            Some((date_used, close)) => Ok((close, date_used, PriceSource::Provider)),
            None => Err(CloseFailure::NoData),
        },
        Err(PricingError::NoData) => Err(CloseFailure::NoData),
        Err(PricingError::ProviderUnavailable(detail)) => Err(CloseFailure::Provider(detail)),
    }
}

/// Build the dated report.
///
/// `deadline` is a parameter rather than the constant alone so a test can pass
/// `Duration::ZERO` and prove the fail-closed path without waiting 20 s.
///
/// `kinds` filters **rows**, and it decides whether anything is **marked**. Every realized
/// figure and every rollup is computed whatever the selection: a total is not a sum of the
/// rows (the module's own rule — figures come from the replay, never from re-adding rendered
/// cells), and the window's realized P&L must not change because the caller also wanted the
/// lots still open at its end.
///
/// The one thing the selection does change is the price requirement. `market_value` and
/// `unrealized_at_end` are marks, so they exist only when `OPEN_LOT` was asked for: a
/// realized-only selection resolves no close, never calls the provider for one, and reports
/// those two as `null` rather than as a zero the caller did not compute. `cost_basis` stays a
/// number — remaining quantity times unit cost needs no price. A flat position is the one case
/// that keeps a real zero, because there is nothing open to mark.
///
/// The deadline bounds **this function's own** outbound calls, and only those. Per asset the
/// order is one pair prefetch, then one close, each preceded by a deadline check.
///
/// The pair prefetch avoids the network only when the stored pair window is already fresh at
/// `to` (`stored_window_is_fresh` answers from the database on that condition).
/// It does **not** check that the stored window reaches back over the transactions, and when it
/// is fresh-but-short `replay_at`'s per-transaction `get_rate` still falls through to the
/// provider for the uncovered dates (the `select_rate` miss in `get_rate`) — after the last deadline
/// check here. So a slow-but-succeeding provider can still push total elapsed past the ingress
/// bound in that state. No route-local fix exists: `get_historical_prices` owns the fetch
/// decision, and coverage of the stored window is the pricing layer's own stated follow-up
/// (`get_rate`'s note on the bounds it can answer exactly). Fail-closed is unaffected — an in-replay provider failure
/// still returns 503 or 422 rather than a partial payload.
#[allow(clippy::too_many_arguments)]
pub async fn build_tax_report(
    pool: &DbPool,
    currency_service: &CurrencyService,
    portfolio: &Portfolio,
    assets: &[Asset],
    strategy: &str,
    threshold_days: i64,
    window: &ReportWindow,
    kinds: &[RowKind],
    deadline: Duration,
) -> Result<ReportResponse, ReportError> {
    let start = Instant::now();
    let expired = || start.elapsed() >= deadline;

    // Every asset's transactions first: the effective window's start is the portfolio's
    // earliest transaction, which is not knowable one asset at a time. Borrowed, not
    // cloned: `Asset` is not `Clone` and the caller owns the rows for the whole call.
    let mut loaded: Vec<(&Asset, Vec<Transaction>)> = Vec::with_capacity(assets.len());
    for asset in assets {
        let txs = sqlx::query_as!(
            Transaction,
            "SELECT t.id, t.asset_id, t.type, t.quantity, t.price, t.fee, t.date,
                    t.provenance_portfolio_id, p.name AS provenance_portfolio_name
             FROM transactions t
             JOIN portfolios p ON p.id = t.provenance_portfolio_id
             WHERE t.asset_id = $1 ORDER BY t.id",
            asset.id
        )
        .fetch_all(pool)
        .await
        .map_err(|e| ReportError::internal(e.to_string()))?;
        loaded.push((asset, txs));
    }

    let first_in_scope = loaded
        .iter()
        .flat_map(|(_, txs)| txs.iter())
        .filter(|tx| tx.date.date_naive() <= window.to)
        .map(|tx| tx.date.date_naive())
        .min();
    let requested_from = window.from.or(first_in_scope);

    // One read for the whole portfolio, before the loop: this route runs on every portfolio
    // open, and a per-asset read here would be an N+1 on the hottest path in the app.
    let ids: Vec<i64> = loaded.iter().map(|(a, _)| a.id).collect();
    let provider_symbols = crate::services::identity::provider_symbols_for(pool, &ids).await;

    let mut missing = MissingItems::new();
    let mut asset_totals = Vec::new();
    let mut rows = Vec::new();
    let mut totals = ReportTotals::zero();

    for (asset, txs) in &loaded {
        // §5.4's fallback: a resolved symbol when there is one, the label otherwise. Absence
        // of a resolution is a cache miss, not a failure.
        let price_symbol = provider_symbols
            .get(&asset.id)
            .map(String::as_str)
            .unwrap_or(&asset.symbol);
        // Same case-insensitive identity rule as above and as in the engine.
        let fx_applied = !asset.currency.eq_ignore_ascii_case(&portfolio.base_currency);
        // A split dated after the window end changed nothing inside the window, and the
        // replay's filter is what makes that true of the figures as well as the flag.
        let split_applied = txs.iter().any(|tx| {
            tx.r#type.to_uppercase() == "SPLIT" && tx.date.date_naive() <= window.to
        });

        let in_scope = txs.iter().any(|tx| tx.date.date_naive() <= window.to);
        if !in_scope {
            // Nothing dated at or before the window end: nothing realized, nothing open,
            // and no close to obtain — so no outbound call and no failure either.
            asset_totals.push(AssetTotals::empty(asset, fx_applied, split_applied));
            continue;
        }

        // Whether this selection wants the open position marked. `OPEN_LOT` is the only kind
        // that carries a mark, so a selection without it never resolves a close: the sale legs
        // are computed from recorded transaction prices, and `cost_basis` is quantity times
        // unit cost, which is arithmetic rather than a price. That is what makes a realized-only
        // report every bit as price-free as a report about a flat position -- and it is why the
        // two marks below are `None` rather than a number the caller did not ask for.
        let marks_requested = kinds.contains(&RowKind::OpenLot);

        if fx_applied {
            if expired() {
                return Err(ReportError::deadline());
            }
            // The pair, not the provider's ticker: `fx_rates` is keyed by currency codes and
            // `get_historical_rates` is the reader that names them. It writes what it fetches
            // to the same table, so the prefetch below and `replay_at`'s per-date `get_rate`
            // share one store.
            let earliest = txs.iter()
                .map(|tx| tx.date.date_naive())
                .min()
                .expect("the asset has at least one transaction");
            let warm_start = earliest - chrono::Duration::days(FX_LOOKBACK_DAYS);
            // A realized-only selection needs rates only at transaction dates. End the
            // prefetch there rather than at `window.to`, which would demand a fresh
            // valuation-date tail for a mark nobody asked for and turn cached
            // transaction-date rates into an unnecessary provider call or outage.
            let prefetch_end = if marks_requested {
                window.to
            } else {
                txs.iter()
                    .map(|tx| tx.date.date_naive())
                    .filter(|date| *date <= window.to)
                    .max()
                    .expect("the asset has at least one transaction at or before the window end")
            };
            match currency_service
                .get_historical_rates(
                    &asset.currency,
                    &portfolio.base_currency,
                    warm_start,
                    prefetch_end,
                    pool,
                )
                .await
            {
                Ok(_) => {}
                Err(PricingError::NoData) => {
                    missing.add_rate(&asset.currency, &portfolio.base_currency);
                    continue;
                }
                Err(PricingError::ProviderUnavailable(detail)) => {
                    return Err(ReportError::provider(detail));
                }
            }
        }

        if expired() {
            return Err(ReportError::deadline());
        }
        // `price_symbol`, not `asset.symbol`: the provider is asked for the spelling it
        // knows the instrument under. It is the only thing the spelling decides now — the
        // stored close is keyed by the asset, so `resolve_close` reads this asset's own
        // history whether the user's label or the provider's symbol filled the cache.
        let (mut price_date_used, mut price_source, replay) = if !marks_requested {
            // One replay at a price nothing reads: `market_value` and `unrealized_gain_loss`
            // are discarded below, and every other field the replay produces -- the sale
            // legs, the lots' quantities and unit costs -- is price-free. Asking for a close
            // here would be a provider call, a failure mode and a 422 for a figure this
            // selection does not carry.
            match TaxLotEngine::replay_at(
                txs, window.to, window.to, Decimal::ZERO, &asset.currency,
                &portfolio.base_currency, currency_service, strategy, threshold_days, pool,
            )
            .await
            {
                Ok(replay) => (None, None, replay),
                Err(e) => match classify_replay_failure(&e) {
                    ReplayFailure::Database(detail) => return Err(ReportError::internal(detail)),
                    ReplayFailure::Provider(detail) => return Err(ReportError::provider(detail)),
                    ReplayFailure::Rate => {
                        missing.add_rate(&asset.currency, &portfolio.base_currency);
                        continue;
                    }
                },
            }
        } else {
            match resolve_close(currency_service, pool, asset.id, price_symbol, window.to).await {
                Ok((close, date_used, source)) => {
                    let replay = match TaxLotEngine::replay_at(
                        txs, window.to, window.to, close, &asset.currency,
                        &portfolio.base_currency, currency_service, strategy, threshold_days, pool,
                    )
                    .await
                    {
                        Ok(replay) => replay,
                        Err(e) => match classify_replay_failure(&e) {
                            ReplayFailure::Database(detail) => {
                                return Err(ReportError::internal(detail));
                            }
                            ReplayFailure::Provider(detail) => {
                                return Err(ReportError::provider(detail));
                            }
                            // The symbol's close resolved, so the lookup that failed is the
                            // pair's, and the item names it. The probe arm spells this same
                            // gap as `missing_prices`, because there the symbol's close is
                            // the lookup that did not answer.
                            ReplayFailure::Rate => {
                                missing.add_rate(&asset.currency, &portfolio.base_currency);
                                continue;
                            }
                        },
                    };
                    (Some(date_used), Some(source), replay)
                }
                Err(CloseFailure::NoData) => {
                    if expired() {
                        return Err(ReportError::deadline());
                    }
                    // No close, but a close may be exactly what this asset does not need.
                    // Ask the engine -- the only code that defines openness -- with a zero
                    // price: a flat position marks nothing, so the price is irrelevant.
                    match TaxLotEngine::replay_at(
                        txs, window.to, window.to, Decimal::ZERO, &asset.currency,
                        &portfolio.base_currency, currency_service, strategy, threshold_days, pool,
                    )
                    .await
                    {
                        Ok(probe) if !probe.open_lots.is_empty() => {
                            missing.add_price(&asset.symbol);
                            continue;
                        }
                        Ok(probe) => (None, None, probe),
                        Err(e) => match classify_replay_failure(&e) {
                            // A database failure is a database failure whoever found it, and
                            // an unreachable provider must not be reported as a symbol the
                            // user got wrong: both are classified as the resolved-close arm
                            // classifies them.
                            ReplayFailure::Database(detail) => {
                                return Err(ReportError::internal(detail));
                            }
                            ReplayFailure::Provider(detail) => {
                                return Err(ReportError::provider(detail));
                            }
                            // An unanswerable probe must not re-classify a missing price
                            // into a missing rate: the symbol's close is the lookup that
                            // did not answer, so the item names the symbol. The
                            // resolved-close arm names the pair for this same gap.
                            ReplayFailure::Rate => {
                                eprintln!(
                                    "WARN: open-lot probe failed for {}: {}",
                                    asset.symbol, e
                                );
                                missing.add_price(&asset.symbol);
                                continue;
                            }
                        },
                    }
                }
                Err(CloseFailure::Provider(detail)) => return Err(ReportError::provider(detail)),
                Err(CloseFailure::Database(detail)) => return Err(ReportError::internal(detail)),
            }
        };

        // Provenance is nulled because the position is flat, not because the close failed:
        // a close that was resolved and then priced nothing is not information a tax file
        // should carry, and leaving it would make the file depend on a warm cache.
        if replay.open_lots.is_empty() {
            price_date_used = None;
            price_source = None;
        }

        let in_window = |date: NaiveDate| {
            requested_from.is_none_or(|from| date >= from) && date <= window.to
        };
        let realized_in_window: Decimal = replay.sell_breakdowns.iter()
            .filter(|b| in_window(b.sell_date.date_naive()))
            .map(|b| b.realized_pnl)
            .sum();
        let realized_cumulative: Decimal = replay.sell_breakdowns.iter()
            .map(|b| b.realized_pnl)
            .sum();
        // The marks. `market_value` is `None` only when there are open lots and this selection
        // did not ask for them to be priced: a flat position's mark is genuinely zero, and no
        // close was needed to know it. `unrealized_at_end` follows the mark because it is that
        // mark minus cost basis -- with no mark there is no gain to state, and `-cost_basis`
        // would be a fabricated total loss.
        let cost_basis: Decimal = replay.open_lots.iter()
            .map(|lot| lot.remaining_qty * lot.unit_cost)
            .sum();
        let market_value: Option<Decimal> = if replay.open_lots.is_empty() {
            Some(Decimal::ZERO)
        } else if marks_requested {
            Some(replay.open_lots.iter().map(|lot| lot.market_value).sum())
        } else {
            None
        };
        // Derived from the two figures rather than by adding the per-lot gains, so Goal 2's
        // equality is a comparison of two independently computed numbers.
        let unrealized_at_end: Option<Decimal> = market_value.map(|market_value| market_value - cost_basis);

        // Row kinds are a projection of the replay, applied here and nowhere else: the
        // JSON, the CSV and the screen all render this one vector, so a selection cannot
        // reach one artifact and miss another. `UNMATCHED` keeps its own quantity guard,
        // because a sell with nothing unmatched has no row to filter out.
        for breakdown in &replay.sell_breakdowns {
            if !in_window(breakdown.sell_date.date_naive()) {
                continue;
            }
            let sell = txs.iter()
                .find(|tx| tx.id == breakdown.sell_transaction_id)
                .expect("every breakdown came from this transaction set");
            if kinds.contains(&RowKind::SoldLot) {
                for matched in &breakdown.matches {
                    rows.push(ReportRow::sold_lot(
                        asset, price_date_used, replay.fx_rate_date_used,
                        price_source, sell, breakdown, matched,
                    ));
                }
            }
            if kinds.contains(&RowKind::Unmatched) && breakdown.unmatched_qty > Decimal::ZERO {
                rows.push(ReportRow::unmatched(
                    asset, price_date_used, replay.fx_rate_date_used,
                    price_source, sell, breakdown,
                ));
            }
        }
        if kinds.contains(&RowKind::OpenLot) {
            for lot in &replay.open_lots {
                rows.push(ReportRow::open_lot(
                    asset, price_date_used, replay.fx_rate_date_used,
                    price_source, lot,
                ));
            }
        }

        totals.realized_in_window += realized_in_window;
        totals.realized_cumulative += realized_cumulative;
        totals.add_marks(market_value, unrealized_at_end);
        totals.cost_basis += cost_basis;

        asset_totals.push(AssetTotals {
            asset_id: asset.id,
            symbol: asset.symbol.clone(),
            asset_type: asset.asset_type.clone(),
            asset_currency: asset.currency.clone(),
            realized_in_window,
            realized_cumulative,
            unrealized_at_end,
            market_value,
            cost_basis,
            price_date_used,
            fx_rate_date_used: replay.fx_rate_date_used,
            price_source,
            fx_applied,
            split_applied,
        });
    }

    if !missing.is_empty() {
        // Fail closed. A partial tax report is the outcome Goal 5 exists to prevent, so
        // "return what was collected" is not an option.
        return Err(ReportError::no_data(missing));
    }

    Ok(ReportResponse {
        context: ReportContext {
            portfolio_id: portfolio.id,
            portfolio_name: portfolio.name.clone(),
            base_currency: portfolio.base_currency.clone(),
            strategy: strategy.to_string(),
            threshold_days,
            requested_from,
            requested_to: window.to,
            splits_note: SPLITS_NOTE.to_string(),
            kinds: kinds.to_vec(),
        },
        asset_totals,
        totals,
        rows,
    })
}
