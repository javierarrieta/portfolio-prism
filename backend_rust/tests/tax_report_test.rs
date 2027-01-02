//! The dated tax report: the payload's typing, the three reconciliation equalities and
//! the failure contract.
//!
//! Hermetic by construction, like `fx_pricing_test.rs`: every close a test here needs is
//! seeded into `asset_prices` for the asset that holds it, and every rate into `fx_rates` by
//! currency pair, and the pricing layer reads the database before the provider. The two
//! payload tests below need no price and no rate at all — they never open a database;
//! `mod common` arrived with the first test that seeds one (Task 4), which is also what retires
//! the dead-code warnings on its helpers.

mod common;

use backend_rust::api_routes::analytics::{
    build_tax_report, pricing_failure_status, MissingItems, ReportError, ReportWindow,
};
use backend_rust::models::{Asset, Portfolio, Transaction};
use backend_rust::schemas::{DatedLot, LotMatch, PriceSource, ReportRow, RowKind, SellBreakdown};
use backend_rust::services::currency_service::PricingError;
use chrono::{DateTime, NaiveDate, Utc};
use common::{
    build_rocket, build_rocket_pricing, db_with_user, offline_pricing_service, seed_split_sync,
};
use common::MockYahoo;
use rocket::http::Status;
use rocket::local::asynchronous::Client;
use rust_decimal::Decimal;
use backend_rust::db::DbPool;
use std::str::FromStr;
use std::time::Duration;

fn day(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}

fn ts(s: &str) -> DateTime<Utc> {
    day(s).and_hms_opt(0, 0, 0).unwrap().and_utc()
}

fn dec(s: &str) -> Decimal {
    Decimal::from_str(s).unwrap()
}

fn fixture_asset() -> Asset {
    Asset {
        id: 1,
        portfolio_id: 1,
        symbol: "AAPL".to_string(),
        name: "Apple".to_string(),
        asset_type: "STOCK".to_string(),
        sector: None,
        currency: "USD".to_string(),
        isin: None,
        exchange: None,
    }
}

fn fixture_sell(id: i64) -> Transaction {
    Transaction {
        id,
        asset_id: 1,
        r#type: "SELL".to_string(),
        quantity: "100.0".to_string(),
        price: "130.0".to_string(),
        fee: "0.0".to_string(),
        date: ts("2024-12-01"),
        provenance_portfolio_id: 1,
        provenance_portfolio_name: "Origin".to_string(),
    }
}

/// A sell of 100 units against TWO buy lots (60 matched + 20 matched) with 20 units
/// unmatched. Two matches is the point: with a single match, `LotMatch.pnl`,
/// `.cost_basis` and `.proceeds` are numerically identical to the `SellBreakdown`'s
/// aggregates, so wiring `lot_pnl` from the breakdown instead of the match compiles
/// clean and passes every assertion — while over-reporting on any real multi-lot sell,
/// because every lot row would carry the whole sell's P&L. `lot_pnl` is the column the
/// CSV sums. The two sources now differ (1800 vs 2200) and a swap fails.
fn fixture_breakdown(sell_id: i64) -> SellBreakdown {
    SellBreakdown {
        sell_transaction_id: sell_id,
        sell_date: ts("2024-12-01"),
        sell_provenance_portfolio_id: 1,
        sell_provenance_portfolio_name: "Origin".to_string(),
        sold_qty: dec("100.0"),
        matched_qty: dec("80.0"),
        unmatched_qty: dec("20.0"),
        proceeds: dec("10200.0"),
        cost_basis: dec("8000.0"),
        realized_pnl: dec("2200.0"),
        matches: vec![
            LotMatch {
                buy_transaction_id: 1,
                buy_date: ts("2024-01-01"),
                buy_provenance_portfolio_id: 1,
                buy_provenance_portfolio_name: "Origin".to_string(),
                buy_price: dec("100.0"),
                unit_cost: dec("100.0"),
                matched_qty: dec("60.0"),
                lot_qty_before_match: dec("60.0"),
                cost_basis: dec("6000.0"),
                proceeds: dec("7800.0"),
                pnl: dec("1800.0"),
                holding_days: 335,
                term: None,
            },
            LotMatch {
                buy_transaction_id: 2,
                buy_date: ts("2024-02-01"),
                buy_provenance_portfolio_id: 1,
                buy_provenance_portfolio_name: "Origin".to_string(),
                buy_price: dec("100.0"),
                unit_cost: dec("100.0"),
                matched_qty: dec("20.0"),
                lot_qty_before_match: dec("40.0"),
                cost_basis: dec("2000.0"),
                proceeds: dec("2400.0"),
                pnl: dec("400.0"),
                holding_days: 304,
                term: None,
            },
        ],
    }
}

#[test]
fn an_unmatched_row_serialises_its_money_cells_as_null_not_zero() {
    // The rule the whole payload obeys: a consumer has to be able to tell "not
    // applicable" from "zero". `UNMATCHED` is where every money cell is inapplicable,
    // which makes it the row kind where a default would be easiest and least visible.
    let asset = fixture_asset();
    let sell = fixture_sell(7);
    let breakdown = fixture_breakdown(7);
    let row = ReportRow::unmatched(&asset, None, None, Some(PriceSource::Database), &sell, &breakdown);
    let v = serde_json::to_value(&row).unwrap();

    assert_eq!(v["row_type"], RowKind::Unmatched.as_str());
    assert_eq!(v["sell_transaction_id"], 7);
    assert_eq!(v["unmatched_qty"], "20.0");
    assert!(v["lot_pnl"].is_null(), "money that does not exist is null, not \"0\"");
    assert!(v["realized_pnl"].is_null());
    assert!(v["proceeds"].is_null());
    assert!(v["cost_basis"].is_null(), "the sell's matched-only allocations stay null");
    assert!(v["lot_cost_basis"].is_null());
    assert!(v["lot_proceeds"].is_null());
    assert!(v["buy_transaction_id"].is_null());
    assert_eq!(v["price_source"], "database");
    // The as-entered sell facts are NOT money allocations: they are what the user typed,
    // and dropping them would make the row unlabelable.
    assert_eq!(v["sell_price"], "130.0");
    assert_eq!(v["sell_fee"], "0.0");
    // Asset identity is plumbed through `of` and was asserted by nothing.
    assert_eq!(v["asset_id"], 1);
    assert_eq!(v["symbol"], "AAPL");
    assert_eq!(v["asset_type"], "STOCK");
    assert_eq!(v["asset_currency"], "USD");
}

#[test]
fn a_sold_lot_row_carries_money_as_decimal_strings() {
    let asset = fixture_asset();
    let sell = fixture_sell(3);
    let breakdown = fixture_breakdown(3);
    let matched = &breakdown.matches[0];
    let row = ReportRow::sold_lot(
        &asset, Some(day("2024-06-30")), None, Some(PriceSource::Database),
        &sell, &breakdown, matched,
    );
    let v = serde_json::to_value(&row).unwrap();

    assert_eq!(v["row_type"], RowKind::SoldLot.as_str());
    // The two P&L figures come from DIFFERENT sources and the fixture makes them differ:
    // `lot_pnl` is this match's `LotMatch.pnl` (1800), `realized_pnl` is the whole sell's
    // matched total from `SellBreakdown` (2200). Wiring either from the other compiles
    // clean and would make every lot row of a multi-lot sell carry the entire sell's P&L.
    assert_eq!(v["lot_pnl"], "1800.0", "this match's pnl, not the sell's total");
    assert_eq!(v["realized_pnl"], "2200.0", "the sell's matched total, not this match's");
    assert_eq!(v["lot_cost_basis"], "6000.0");
    assert_eq!(v["lot_proceeds"], "7800.0");
    assert_eq!(v["cost_basis"], "8000.0", "sell-level matched-only figure");
    assert_eq!(v["proceeds"], "10200.0", "sell-level matched-only figure");
    assert_eq!(v["sell_price"], "130.0", "as entered, in the asset's currency");
    assert_eq!(v["unmatched_qty"], "20.0", "the sell's context repeats on every lot row");
    assert_eq!(v["sell_transaction_id"], 3, "from the sell, not the breakdown");
    assert!(v["market_value"].is_null(), "an open-lot cell on a sold-lot row");
    assert_eq!(v["price_date_used"], "2024-06-30");
    assert_eq!(v["symbol"], "AAPL");
    assert_eq!(v["asset_currency"], "USD");
}

/// `open_lot` is the one `ReportRow` constructor that reads a type with no `Serialize`
/// (`DatedLot`), so until Task 4 builds a real replay nothing else would notice a wrong
/// field mapping. `market_value` taken from the wrong source, or the two quantity fields
/// swapped, compiles clean and silently misreports an open position on a tax file.
/// Asserted by value, not by wire form: this is a mapping test, not a contract test.
#[test]
fn an_open_lot_row_maps_every_dated_lot_field_and_leaves_the_sell_side_null() {
    let lot = DatedLot {
        buy_transaction_id: 7,
        buy_date: ts("2024-01-01"),
        buy_provenance_portfolio_id: 1,
        buy_provenance_portfolio_name: "Origin".to_string(),
        buy_price: dec("100.0"),
        original_qty: dec("120.0"),
        remaining_qty: dec("80.0"),
        unit_cost: dec("50.0"),
        market_value: dec("12500.0"),
        unrealized_gain_loss: dec("2500.0"),
        unrealized_roi: Some(dec("0.25")),
    };

    let row = ReportRow::open_lot(
        &fixture_asset(),
        Some(day("2024-06-30")),
        Some(day("2024-06-29")),
        Some(PriceSource::Database),
        &lot,
    );

    assert_eq!(row.row_type, RowKind::OpenLot);
    assert_eq!(row.buy_transaction_id, Some(7));
    assert_eq!(row.buy_date, Some(ts("2024-01-01")));
    assert_eq!(row.buy_price, Some(dec("100.0")));
    assert_eq!(row.unit_cost, Some(dec("50.0")));
    assert_eq!(row.original_qty, Some(dec("120.0")));
    assert_eq!(
        row.remaining_qty,
        Some(dec("80.0")),
        "the two quantity fields must not land in each other's column"
    );
    assert_eq!(row.market_value, Some(dec("12500.0")));
    assert_eq!(row.unrealized_gain_loss, Some(dec("2500.0")));
    assert_eq!(row.unrealized_roi, Some(dec("0.25")));
    assert_eq!(row.price_date_used, Some(day("2024-06-30")));
    assert_eq!(row.fx_rate_date_used, Some(day("2024-06-29")));

    // An open lot has no sell. Every sell-side cell is null, not zero — a zero would read
    // as a realized figure of nothing rather than the absence of a sale.
    assert_eq!(row.sell_transaction_id, None);
    assert_eq!(row.sell_date, None);
    assert_eq!(row.sold_qty, None);
    assert_eq!(row.sell_price, None);
    assert_eq!(row.sell_fee, None);
    assert_eq!(row.proceeds, None);
    assert_eq!(row.cost_basis, None);
    assert_eq!(row.realized_pnl, None);
    // An open lot has no holding period and no HYBRID term bucket claimed for it.
    assert_eq!(row.holding_days, None);
    assert_eq!(row.term, None);
}

// --------------------------------------------------------------------------------------
// The dated route: the window, the reconciliation equalities and the failure contract.
// --------------------------------------------------------------------------------------

/// One portfolio, two assets and four transactions, with a close seeded for each asset
/// up to `through`. The window end a test uses must be no later than `through`, or the
/// pricing layer stops answering from the database.
///
/// SOLDIT: buys 60 @ 100 (Jan) and 40 @ 130 (Mar), sells 100 @ 130 (May) and 10 @ 140
/// (late June) — so the May sell drains both lots (60 * 30 + 40 * 0 = 1800 realized) and
/// the 10 June units have no lot left to match, which is the row kind that carries nulls.
/// HELDIT: one buy of 50 @ 200 (Feb), which is the open lot.
///
/// *** DEVIATION FROM THE BRIEF, RECORDED: the brief's buy was 40 @ 120. *** With 120 the
/// fixture is 100 bought against 90 sold, so the June sell is fully matched (10 of lot2's
/// remaining 20), nothing is unmatched, `realized_in_window` is 200 and
/// `realized_cumulative` is 2200 — every one of the money assertions in
/// `the_window_selects_the_sells_but_not_the_lots_behind_them` is then false while the
/// fixture's own comment ("10 units are unmatched") is also false. The assertions encode
/// the test's point (a sell outside the window still counts in the cumulative total, and
/// an unmatched tail realizes nothing and is a row of its own), so the *fixture* is what
/// moved: 40 @ 130 puts the May sell's realized at exactly 1800 and leaves the June sell
/// with nothing to match. See the task-4 report, defects §1.
async fn fixture(pool: &DbPool, user: i64, through: &str) -> (i64, i64, i64) {
    let port_id = common::seed_portfolio(pool, user, "Dated", "USD").await;
    let sold = common::seed_asset(pool, port_id, "SOLDIT", "Sold it").await;
    let held = common::seed_asset(pool, port_id, "HELDIT", "Held it").await;

    common::seed_transaction_at(pool, sold, "BUY", 60.0, 100.0, 0.0, "2024-01-01T00:00:00Z").await;
    common::seed_transaction_at(pool, sold, "BUY", 40.0, 130.0, 0.0, "2024-03-01T00:00:00Z").await;
    common::seed_transaction_at(pool, sold, "SELL", 100.0, 130.0, 0.0, "2024-05-01T00:00:00Z").await;
    common::seed_transaction_at(pool, sold, "SELL", 10.0, 140.0, 0.0, "2024-06-25T00:00:00Z").await;
    common::seed_transaction_at(pool, held, "BUY", 50.0, 200.0, 0.0, "2024-02-01T00:00:00Z").await;

    common::seed_daily_prices(pool, sold, "2024-01-01", through, "110.0").await;
    common::seed_daily_prices(pool, held, "2024-02-01", through, "220.0").await;
    // No split is seeded, so this only has to keep `sync_splits_for_asset` on its cache
    // path for the undated call.
    seed_split_sync(pool, sold).await;
    seed_split_sync(pool, held).await;

    (port_id, sold, held)
}

fn dec_at(v: &serde_json::Value, path: &str) -> Decimal {
    Decimal::from_str(v.pointer(path).and_then(|p| p.as_str()).unwrap_or_else(|| panic!("{path} missing"))).unwrap()
}

/// The loaded rows `build_tax_report` takes, read back through SQLx: two three-line
/// helpers, because that function takes the rows rather than the ids.
async fn load_fixture_portfolio(pool: &DbPool, id: i64) -> Portfolio {
    sqlx::query_as::<_, Portfolio>("SELECT * FROM portfolios WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn load_fixture_assets(pool: &DbPool, portfolio_id: i64) -> Vec<Asset> {
    sqlx::query_as::<_, Asset>("SELECT * FROM assets WHERE portfolio_id = $1")
        .bind(portfolio_id)
        .fetch_all(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_dated_report_sums_its_own_rows_and_agrees_with_the_undated_summary() {
    // Goal 1, all three equalities, under all three strategies:
    // (a) the sold-lot rows' `lot_pnl` sum to the asset's `realized_in_window`;
    // (b) with `from` at the portfolio's first transaction, that sum is also the asset's
    //     `realized_pnl` on the undated endpoint, which is fully driven here because the
    //     window is the whole history and both calls price from the same seeded rows;
    // (c) the open-lot rows' `unrealized_gain_loss` sums to `unrealized_at_end`.
    let (pool, user) = db_with_user("a_dated_report_sums_its_own_rows_and_agrees_with_the_undated_summary").await;
    let through = Utc::now().date_naive().to_string();
    let (port_id, _, _) = fixture(&pool, user, &through).await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    for strategy in ["FIFO", "LIFO", "HYBRID"] {
        let dated = client
            .get(format!(
                "/api/portfolios/{port_id}/tax-summary?strategy={strategy}&threshold_days=30&from=2024-01-01&to={through}&kinds=SOLD_LOT,OPEN_LOT,UNMATCHED"
            ))
            .dispatch()
            .await;
        assert_eq!(dated.status(), Status::Ok, "{strategy}");
        let report: serde_json::Value = serde_json::from_str(&dated.into_string().await.unwrap()).unwrap();

        for totals in report["asset_totals"].as_array().unwrap() {
            let symbol = totals["symbol"].as_str().unwrap();
            let rows: Vec<&serde_json::Value> = report["rows"].as_array().unwrap().iter()
                .filter(|r| r["symbol"] == symbol)
                .collect();

            let sold: Decimal = rows.iter()
                .filter(|r| r["row_type"] == "SOLD_LOT")
                .map(|r| dec_at(r, "/lot_pnl"))
                .sum();
            assert_eq!(sold, dec_at(totals, "/realized_in_window"), "{strategy}/{symbol}: rows must sum to the server total");

            let open: Decimal = rows.iter()
                .filter(|r| r["row_type"] == "OPEN_LOT")
                .map(|r| dec_at(r, "/unrealized_gain_loss"))
                .sum();
            assert_eq!(open, dec_at(totals, "/unrealized_at_end"), "{strategy}/{symbol}");
        }

        // The rollup is the server's, and the rows must not be the only source of it.
        let rollup: Decimal = report["asset_totals"].as_array().unwrap().iter()
            .map(|t| dec_at(t, "/realized_in_window"))
            .sum();
        assert_eq!(rollup, dec_at(&report, "/totals/realized_in_window"), "{strategy}");

        let undated = client
            .get(format!("/api/portfolios/{port_id}/tax-summary?strategy={strategy}&threshold_days=30"))
            .dispatch()
            .await;
        let summary: serde_json::Value = serde_json::from_str(&undated.into_string().await.unwrap()).unwrap();
        for asset in summary["assets"].as_array().unwrap() {
            let symbol = asset["symbol"].as_str().unwrap();
            let dated_asset = report["asset_totals"].as_array().unwrap().iter()
                .find(|t| t["symbol"] == symbol)
                .unwrap();
            assert_eq!(
                dec_at(dated_asset, "/realized_cumulative"),
                dec_at(asset, "/realized_pnl"),
                "{strategy}/{symbol}: cumulative realized must equal what the Holdings tab shows",
            );
        }
    }
}

#[tokio::test]
async fn an_undated_call_still_returns_the_shape_the_statement_reads() {
    // Review Focus 5. The printable statement and `PortfolioDetail` read `assets[].tax_lots`,
    // `current_shares` and `total_portfolio_value`, none of which the typed report carries.
    // If this test fails because `context` appears and `assets` does not, the typed payload
    // has replaced the legacy response and both shipped screens are broken.
    let (pool, user) = db_with_user("an_undated_call_still_returns_the_shape_the_statement_reads").await;
    let through = Utc::now().date_naive().to_string();
    let (port_id, _, _) = fixture(&pool, user, &through).await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!("/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30"))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();

    assert!(body["assets"].is_array());
    assert!(body["assets"][0]["tax_lots"].is_array());
    assert!(body["assets"][0]["current_shares"].is_string());
    assert!(body["total_portfolio_value"].is_string());
    assert_eq!(body["strategy"], "FIFO");
    assert!(body.get("rows").is_none(), "the legacy shape has no rows");
    assert!(body.get("context").is_none(), "and no run context");
}

/// The undated path's response *shape* is unchanged, but its `strategy` **value** is not,
/// and this is the one place Task 4 silently altered live behaviour. Before Task 4 the route
/// did `strategy.unwrap_or_else(|| "FIFO")` and passed the string through verbatim, so
/// `?strategy=lifo` reached the engine's `_ =>` arm (`tax_engine.rs:722`), computed **FIFO**,
/// and echoed back `"lifo"` — a number labelled with a method that produced it. Task 4 routes
/// the undated path through `normalize_strategy`, so the same request now computes LIFO and
/// echoes `"LIFO"`. That is the truthful reading and it is what the dated path already did,
/// so it is kept — but it is a behaviour change, not a preservation, and the shipped UI only
/// ever sends the three uppercase tokens (`PortfolioDetail.tsx:179-181`), which is why no
/// other test noticed. Pinned here so the next person does not rediscover it.
#[tokio::test]
async fn an_undated_call_normalizes_the_strategy_it_echoes() {
    let (pool, user) = db_with_user("an_undated_call_normalizes_the_strategy_it_echoes").await;
    let through = Utc::now().date_naive().to_string();
    let (port_id, _, _) = fixture(&pool, user, &through).await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!("/api/portfolios/{port_id}/tax-summary?strategy=lifo"))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();

    assert_eq!(
        body["strategy"], "LIFO",
        "lowercase is normalized, not echoed verbatim as it was before Task 4"
    );
    // An unrecognised token still collapses to FIFO rather than erroring: permissive is the
    // dated path's opposite, and this is decision D6.
    let resp = client
        .get(format!("/api/portfolios/{port_id}/tax-summary?strategy=nonsense"))
        .dispatch()
        .await;
    let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
    assert_eq!(body["strategy"], "FIFO");
}

#[tokio::test]
async fn the_undated_path_still_names_the_strategy_the_engine_used() {
    // The spec's file 6 fix: the response must name the matching method the engine actually
    // used. It does — by normalizing, not by echoing. `?strategy=average_cost` falls through to
    // FIFO in the engine (`tax_engine.rs:722`) AND now reports `FIFO`, because the undated path
    // goes through `normalize_strategy` (`analytics.rs:678-684`). Before Task 4 it echoed
    // `average_cost` verbatim while the engine ran FIFO, which is the bug this test exists to
    // keep fixed. See `an_undated_call_normalizes_the_strategy_it_echoes` for the lowercase case.
    let (pool, user) = db_with_user("the_undated_path_still_names_the_strategy_the_engine_used").await;
    let through = Utc::now().date_naive().to_string();
    let (port_id, _, _) = fixture(&pool, user, &through).await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!("/api/portfolios/{port_id}/tax-summary?strategy=average_cost&threshold_days=30"))
        .dispatch()
        .await;
    let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
    assert_eq!(body["strategy"], "FIFO", "the response must not name a method the engine did not use");
}

#[tokio::test]
async fn a_window_end_on_a_non_trading_day_reports_the_close_it_used() {
    // 2024-06-30 is a Sunday and the fixture stops on the Friday before it (2 days, inside
    // `PRICE_WINDOW_FRESH_DAYS = 4`), so the database answers. The open asset must state
    // which close priced it — silent substitution is the failure Goal 5 names — while the
    // flat asset states none, because its close priced nothing.
    let (pool, user) = db_with_user("a_window_end_on_a_non_trading_day_reports_the_close_it_used").await;
    let (port_id, _, _) = fixture(&pool, user, "2024-06-28").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!("/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&to=2024-06-30&kinds=SOLD_LOT,OPEN_LOT,UNMATCHED"))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let report: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();

    assert_eq!(report["context"]["requested_to"], "2024-06-30");
    assert_eq!(
        report["context"]["requested_from"], "2024-01-01",
        "`to` alone is cumulative from the portfolio's first transaction",
    );
    let totals = report["asset_totals"].as_array().unwrap();
    let sold = totals.iter().find(|t| t["symbol"] == "SOLDIT").expect("SOLDIT");
    let held = totals.iter().find(|t| t["symbol"] == "HELDIT").expect("HELDIT");

    // SOLDIT is flat at the window end — 100 bought, 100 + 10 sold — so the close it
    // resolved priced nothing. Reporting it would make this file's contents depend on
    // whether the provider happened to answer.
    assert_eq!(sold["price_date_used"], serde_json::Value::Null);
    assert_eq!(sold["price_source"], serde_json::Value::Null);
    assert_eq!(sold["market_value"], "0");
    assert_eq!(sold["unrealized_at_end"], "0");
    assert_ne!(sold["realized_cumulative"], "0", "the realized figure still travels");

    // HELDIT is open, so the close it used is still the answer this test exists for.
    assert_eq!(held["price_date_used"], "2024-06-28");
    assert_eq!(held["price_source"], "database");

    for row in report["rows"].as_array().unwrap() {
        let expected = if row["symbol"] == "SOLDIT" {
            serde_json::Value::Null
        } else {
            serde_json::json!("2024-06-28")
        };
        assert_eq!(row["price_date_used"], expected, "{}", row["symbol"]);
    }
}

#[tokio::test]
async fn the_window_selects_the_sells_but_not_the_lots_behind_them() {
    // A sell dated before `from` is out of the window's rows and out of
    // `realized_in_window`, and still part of `realized_cumulative` — and the buy lots it
    // consumed still show up as open lots (or not) at `end`. Getting this wrong changes a
    // filed quarter.
    let (pool, user) = db_with_user("the_window_selects_the_sells_but_not_the_lots_behind_them").await;
    let (port_id, _, _) = fixture(&pool, user, "2024-06-28").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!("/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&from=2024-06-01&to=2024-06-30&kinds=SOLD_LOT,OPEN_LOT,UNMATCHED"))
        .dispatch()
        .await;
    let report: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();

    assert!(report["rows"].as_array().unwrap().iter().all(|r| r["sell_date"].is_null() || r["sell_date"].as_str().unwrap() >= "2024-06-01"));
    let soldit = report["asset_totals"].as_array().unwrap().iter()
        .find(|t| t["symbol"] == "SOLDIT").unwrap();
    // Only the 10 June units are in the window, and all 10 of them are unmatched: FIFO
    // takes the oldest lot first, and the May sell already consumed both lots.
    assert_eq!(dec_at(soldit, "/realized_in_window"), dec("0.0"), "an unmatched tail realizes nothing");
    assert_eq!(dec_at(soldit, "/realized_cumulative"), dec("1800.0") + dec("-0.0") + dec("0.0"));
    let unmatched = report["rows"].as_array().unwrap().iter()
        .filter(|r| r["row_type"] == "UNMATCHED")
        .collect::<Vec<_>>();
    assert_eq!(unmatched.len(), 1, "the June sell's unmatched tail is a row of its own");
    assert!(unmatched[0]["realized_pnl"].is_null());
    assert_eq!(unmatched[0]["unmatched_qty"], "10.0");

    // The half the test's name promised and did not check: a lot bought BEFORE `from` and
    // still open at `to` must still be in scope. If `from` were ever pushed into `replay_at`,
    // HELDIT would have no lots, this row would vanish, and cost basis would silently drop
    // while every other assertion here kept passing.
    let held_open = report["rows"].as_array().unwrap().iter()
        .filter(|r| r["row_type"] == "OPEN_LOT" && r["symbol"] == "HELDIT")
        .collect::<Vec<_>>();
    assert_eq!(held_open.len(), 1, "HELDIT was bought 2024-02-01, before `from`, and is still open at `to`");
    assert_eq!(dec_at(held_open[0], "/remaining_qty"), dec("50.0"));
}

// --------------------------------------------------------------------------------------
// The FX branch of the dated route: no test above crosses a currency boundary.
// --------------------------------------------------------------------------------------

/// One USD-priced asset in a EUR portfolio, partly sold, with the `USDEUR=X` pair seeded
/// so every rate lookup the dated route makes answers from the database.
///
/// The rate rows are the load-bearing detail. `get_rate` answers from
/// `fx_rates` only when the newest stored row is within `PRICE_WINDOW_FRESH_DAYS`
/// of the date asked for (`stored_window_is_fresh`), so every date that needs a
/// rate — the buy's, the sell's and the valuation date — must have a row within four
/// days of it, or the call reaches Yahoo and the test stops being hermetic. The newest
/// rate row is 2024-03-28, **strictly before the window end of 2024-03-31**, so
/// `fx_rate_date_used` cannot be an echo of the request.
///
/// 10 bought @ 100 USD on 2024-01-02 and 6 sold @ 130 USD on 2024-03-08, so the sell is
/// matched and 4 units stay open: one fixture covers both the realized leg and the
/// market-value leg of the conversion.
async fn fx_fixture(pool: &DbPool, user: i64) -> (i64, i64) {
    let port_id = common::seed_portfolio(pool, user, "FX Dated", "EUR").await;
    let asset = common::seed_asset_currency(pool, port_id, "AAPL", "Apple", "USD").await;
    common::seed_transaction_at(pool, asset, "BUY", 10.0, 100.0, 0.0, "2024-01-02T00:00:00Z").await;
    common::seed_transaction_at(pool, asset, "SELL", 6.0, 130.0, 0.0, "2024-03-08T00:00:00Z").await;

    // USD -> EUR closes: 0.8700 on the buy date, 0.9125 on the sell date, 0.9000 on the
    // last row before `to`. All three are inside `FX_LOOKBACK_DAYS` of the end date, so
    // the route's pair prefetch (`get_historical_rates` over the whole span) answers
    // from the database too. Seeded by currency codes, the way `fx_rates` holds a pair:
    // `USDEUR=X` is a URL, not a key, and nothing reads it as one any more.
    common::seed_rate(pool, "USD", "EUR", day("2024-01-02"), "0.8700").await;
    common::seed_rate(pool, "USD", "EUR", day("2024-03-08"), "0.9125").await;
    common::seed_rate(pool, "USD", "EUR", day("2024-03-28"), "0.9000").await;

    // The asset's own close, dated 2024-03-29 rather than 2024-03-28 on purpose: the
    // price date and the rate date deliberately differ, so a cell wired from the other
    // one fails. `resolve_close` only needs the newest row within 4 days of `to`.
    common::seed_price(pool, asset, day("2024-03-29"), "130.0").await;

    (port_id, asset)
}

#[tokio::test]
async fn a_dated_fx_report_converts_to_base_currency_and_reports_the_rate_date_it_used() {
    // Review finding: the `fx_applied` branch of `build_tax_report` had no route-level
    // test at all. This drives the real route across a currency boundary and pins three
    // things at once.
    //
    // 1. `fx_rate_date_used` is the date of the row that produced the rate, NOT the
    //    requested `to`. The newest `USDEUR=X` row is 2024-03-28 while `to` is
    //    2024-03-31; an implementation that echoed the request returns "2024-03-31" and
    //    fails. Copying `price_date_used` here fails too, because that date is
    //    2024-03-29.
    // 2. `fx_applied` is true and `fx_rate_date_used` is non-null on the same asset.
    //    A provenance cell that says a conversion happened and then names no rate date
    //    is the cell that lies. A *flat* position is the one exception: it converts its
    //    realized legs and marks nothing, so `fx_applied` is true beside a null rate date
    //    and `fx_applied` refers to the realized conversion, not to a mark.
    // 3. Every converted money cell is in the PORTFOLIO base currency (EUR), not the
    //    asset's (USD). `LotMatch.buy_price` / `DatedLot.buy_price` are
    //    `tx_price * get_rate(asset, base, buy_date)` and `proceeds` is
    //    `matched_qty * sell_unit_proceeds_base` (`tax_engine.rs:736`), so a report that
    //    skipped the FX leg would print a 100.0 buy and a 130.0 sell.
    let (pool, user) = db_with_user("a_dated_fx_report_converts_to_base_currency_and_reports_the_rate_date_it_used").await;
    let (port_id, _asset) = fx_fixture(&pool, user).await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!("/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&to=2024-03-31&kinds=SOLD_LOT,OPEN_LOT,UNMATCHED"))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let report: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();

    assert_eq!(report["context"]["base_currency"], "EUR");
    let totals = &report["asset_totals"][0];
    assert_eq!(totals["symbol"], "AAPL");
    assert_eq!(totals["asset_currency"], "USD");
    // The response names one base currency; `AssetTotals` has no currency cell of its
    // own (schemas.rs:335-357), and every money figure below is that currency.
    assert_eq!(totals["fx_applied"], true);
    assert_eq!(
        totals["fx_rate_date_used"], "2024-03-28",
        "the rate row's date, not an echo of `to` (2024-03-31) and not the price date (2024-03-29)"
    );
    assert_eq!(totals["price_date_used"], "2024-03-29", "the asset's close, a different date from the rate");

    // Realized leg, each transaction converted at its own date: sell 6 @ 130 USD at the
    // 2024-03-08 rate 0.9125 = 118.625 EUR a unit; cost 6 @ 100 USD at the 2024-01-02
    // rate 0.8700 = 87.0 EUR a unit. P&L = 6 * (118.625 - 87.0) = 189.75 EUR.
    assert_eq!(dec_at(totals, "/realized_in_window"), dec("189.75"));
    // Market-value leg: the 4 units left are marked at the 2024-03-29 close (130.0 USD)
    // converted at the 2024-03-28 rate 0.9000 = 117.0 EUR a unit; cost basis 4 * 87.0
    // = 348.0 EUR.
    assert_eq!(dec_at(totals, "/market_value"), dec("468.0"));
    assert_eq!(dec_at(totals, "/cost_basis"), dec("348.0"));
    assert_eq!(dec_at(totals, "/unrealized_at_end"), dec("120.0"));

    let rows = report["rows"].as_array().unwrap();
    let sold = rows.iter().find(|r| r["row_type"] == "SOLD_LOT")
        .expect("the matched sell is a row");
    assert_eq!(dec_at(sold, "/lot_proceeds"), dec("711.75"), "6 * 118.625 EUR, not 6 * 130 USD");
    assert_eq!(dec_at(sold, "/lot_cost_basis"), dec("522.0"), "6 * 87.0 EUR, not 6 * 100 USD");
    assert_eq!(dec_at(sold, "/lot_pnl"), dec("189.75"));
    assert_eq!(dec_at(sold, "/buy_price"), dec("87.0"), "the lot's buy price is BASE currency, not USD 100");
    assert_eq!(sold["fx_rate_date_used"], "2024-03-28", "the rate date repeats on each row of the asset");

    let open = rows.iter().find(|r| r["row_type"] == "OPEN_LOT")
        .expect("4 units remain open");
    assert_eq!(dec_at(open, "/remaining_qty"), dec("4.0"));
    assert_eq!(dec_at(open, "/buy_price"), dec("87.0"));
    assert_eq!(dec_at(open, "/unit_cost"), dec("87.0"), "cost basis per unit in BASE currency");
    assert_eq!(dec_at(open, "/market_value"), dec("468.0"), "4 * 117.0 EUR");
    assert_eq!(dec_at(open, "/unrealized_gain_loss"), dec("120.0"));
    assert_eq!(open["fx_rate_date_used"], "2024-03-28");
}

/// The mirror of the FX test, and the other half of "the two provenance cells must never
/// disagree": `fx_applied: false` beside a non-null `fx_rate_date_used` would claim a
/// conversion that did not happen. The converse is not an error for a flat position —
/// `fx_applied: true` with a null rate date means the realized legs were converted and
/// nothing was marked. The portfolio and its assets are all USD, so no pair exists and
/// none may be demanded.
#[tokio::test]
async fn a_same_currency_asset_never_reports_a_rate_date() {
    let (pool, user) = db_with_user("a_same_currency_asset_never_reports_a_rate_date").await;
    let (port_id, _, _) = fixture(&pool, user, "2024-06-28").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!("/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&from=2024-01-01&to=2024-06-30"))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let report: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
    for totals in report["asset_totals"].as_array().unwrap() {
        assert_eq!(totals["fx_applied"], false, "{}", totals["symbol"]);
        assert!(
            totals["fx_rate_date_used"].is_null(),
            "{}: no conversion happened, so there is no rate date to report",
            totals["symbol"],
        );
    }
}

/// The validation failures, each of which names the parameter and carries two empty
/// lists. They are all 422 with `retryable: false`: the client typed something the
/// server cannot act on, and retrying changes nothing.
#[tokio::test]
async fn invalid_windows_are_422s_that_name_the_parameter() {
    let (pool, user) = db_with_user("invalid_windows_are_422s_that_name_the_parameter").await;
    let (port_id, _, _) = fixture(&pool, user, Utc::now().date_naive().to_string().as_str()).await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let today = Utc::now().date_naive();
    let tomorrow = (today + chrono::Duration::days(1)).to_string();
    let cases: Vec<(&str, String, &str)> = vec![
        ("from after to", "from=2024-06-30&to=2024-06-01".to_string(), "from"),
        ("future to", format!("to={tomorrow}"), "to"),
        ("future from", format!("from={tomorrow}"), "from"),
        ("unparseable to", "to=31-06-2024".to_string(), "to"),
        ("unparseable from", "from=not-a-date".to_string(), "from"),
        ("unknown strategy", "to=2024-06-30&strategy=average_cost".to_string(), "strategy"),
        ("negative threshold", "to=2024-06-30&threshold_days=-1".to_string(), "threshold_days"),
    ];

    for (label, query, param) in cases {
        let resp = client
            .get(format!("/api/portfolios/{port_id}/tax-summary?{query}"))
            .dispatch()
            .await;
        assert_eq!(resp.status(), Status::UnprocessableEntity, "{label}");
        let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
        assert!(
            body["error"].as_str().unwrap().contains(param),
            "{label}: the body must name the offending parameter, got {}",
            body["error"],
        );
        assert_eq!(body["missing_prices"], serde_json::json!([]), "{label}");
        assert_eq!(body["missing_rates"], serde_json::json!([]), "{label}");
        assert_eq!(body["retryable"], false, "{label}");
    }
}

/// `?from=<tomorrow>` with no `to` must blame `from` and say *why*. The original ordering tested
/// `from > to` first, and an absent `to` defaults to today, so that fired first and answered
/// "must not be after `to`" — naming a parameter the client never sent and sending it looking
/// for one it did not supply. The status was 422 either way, which is why the table above cannot
/// catch it; only the detail can.
#[tokio::test]
async fn a_future_from_alone_blames_from_and_says_future() {
    let (pool, user) = db_with_user("a_future_from_alone_blames_from_and_says_future").await;
    let (port_id, _, _) = fixture(&pool, user, Utc::now().date_naive().to_string().as_str()).await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();
    let tomorrow = (Utc::now().date_naive() + chrono::Duration::days(1)).to_string();

    let resp = client
        .get(format!("/api/portfolios/{port_id}/tax-summary?from={tomorrow}"))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::UnprocessableEntity);
    let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
    let err = body["error"].as_str().unwrap();
    assert!(
        err.contains("future"),
        "must say the date is in the future, not invent a `to` the client never sent: {err}"
    );
    assert!(
        !err.contains("after"),
        "must not blame a comparison against a defaulted `to`: {err}"
    );
}

/// `from` alone means "through today" — a settled value. Every other valid dated test passes
/// `to`, so the one-sided branch was only ever exercised in its invalid form.
#[tokio::test]
async fn a_from_alone_runs_through_today() {
    let (pool, user) = db_with_user("a_from_alone_runs_through_today").await;
    let through = Utc::now().date_naive().to_string();
    let (port_id, _, _) = fixture(&pool, user, &through).await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!("/api/portfolios/{port_id}/tax-summary?from=2024-01-01"))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();

    assert_eq!(body["context"]["requested_from"], "2024-01-01");
    assert_eq!(
        body["context"]["requested_to"], through,
        "an absent `to` is today, not an error and not the first transaction date"
    );
    assert!(body["rows"].as_array().unwrap().iter().count() > 0);
}

#[tokio::test]
async fn a_missing_portfolio_is_404_and_an_unknown_strategy_on_the_undated_path_is_not_an_error() {
    let (pool, user) = db_with_user("a_missing_portfolio_is_404_and_an_unknown_strategy_on_the_undated_path_is_not_an_error").await;
    // Today, not a past date: the undated call below prices through `get_price`, which
    // answers only from a row dated exactly today and otherwise asks the provider. A
    // `through` of 2024-06-28 would make this test reach the network.
    let (port_id, _, _) = fixture(&pool, user, Utc::now().date_naive().to_string().as_str()).await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let missing = client.get("/api/portfolios/9999/tax-summary?strategy=FIFO").dispatch().await;
    assert_eq!(missing.status(), Status::NotFound);

    // Dated-only strictness (decision D6): the same unknown value that is a 422 with a
    // window is a 200 without one.
    let undated = client
        .get(format!("/api/portfolios/{port_id}/tax-summary?strategy=average_cost"))
        .dispatch()
        .await;
    assert_eq!(undated.status(), Status::Ok);
}

#[test]
fn the_missing_item_lists_are_capped_and_the_totals_say_so() {
    // The cap is testable without a provider because it is applied when the collected
    // failures render, not when they are found. See Step 9 for why the collection itself
    // has no hermetic test.
    let mut missing = MissingItems::new();
    for i in 0..21 {
        missing.add_price(&format!("SYM{i}"));
    }
    for i in 0..11 {
        missing.add_rate(&format!("C{i}"), "USD");
    }
    // Duplicates are not items: the list names symbols and pairs, once each.
    missing.add_price("SYM0");
    missing.add_rate("C0", "USD");

    let body = missing.into_error_body("no price or rate exists at or before the requested date");
    assert_eq!(body.missing_prices.len(), 20);
    assert_eq!(body.missing_prices_total, 21);
    assert_eq!(body.missing_rates.len(), 10);
    assert_eq!(body.missing_rates_total, 11);
    assert!(!body.retryable);
}

#[test]
fn a_missing_rate_is_named_as_a_pair_not_a_symbol() {
    let mut missing = MissingItems::new();
    missing.add_rate("EUR", "USD");
    let body = missing.into_error_body("no price or rate exists at or before the requested date");
    assert_eq!(body.missing_rates[0].from, "EUR");
    assert_eq!(body.missing_rates[0].to, "USD");
    assert!(body.missing_prices.is_empty());
}

#[test]
fn the_two_failure_classes_carry_the_right_status_and_retryable_flag() {
    // The contract, pinned on the constructors rather than through a provider.
    let no_data = ReportError::no_data(MissingItems::new());
    assert_eq!(no_data.status, Status::UnprocessableEntity);
    assert!(!no_data.body.retryable);

    let provider = ReportError::provider("timeout".to_string());
    assert_eq!(provider.status, Status::ServiceUnavailable);
    assert!(provider.body.retryable);

    let deadline = ReportError::deadline();
    assert_eq!(deadline.status, Status::ServiceUnavailable);
    assert!(deadline.body.retryable);

    // `PricingError`'s two variants mean different user actions, and the report's mapping
    // is the place that difference becomes a status code.
    assert_eq!(pricing_failure_status(&PricingError::NoData), Status::UnprocessableEntity);
    assert_eq!(
        pricing_failure_status(&PricingError::ProviderUnavailable("timeout".to_string())),
        Status::ServiceUnavailable,
    );
}

#[tokio::test]
async fn the_deadline_fails_closed_instead_of_returning_a_partial_report() {
    // The one hermetic route to a 503: the check runs before the first pricing step, so
    // `Duration::ZERO` trips it with no outbound call at all. A test that waited 20 s
    // would not be worth having.
    let (pool, user) = db_with_user("the_deadline_fails_closed_instead_of_returning_a_partial_report").await;
    let (port_id, _, _) = fixture(&pool, user, "2024-06-28").await;
    let portfolio = load_fixture_portfolio(&pool, port_id).await;
    let assets = load_fixture_assets(&pool, port_id).await;
    let svc = offline_pricing_service();

    let err = build_tax_report(
        &pool, &svc, &portfolio, &assets, "FIFO", 30,
        &ReportWindow { from: None, to: day("2024-06-30") },
        &RowKind::ALL,
        Duration::ZERO,
    )
    .await
    .expect_err("a zero deadline must not produce a report");

    assert_eq!(err.status, Status::ServiceUnavailable);
    assert!(err.body.retryable);
    assert!(err.body.missing_prices.is_empty(), "no partial payload, and no missing items either");
}

#[tokio::test]
async fn an_unpriceable_symbol_is_a_422_that_names_the_symbol() {
    // The production symptom, reproduced: an unpriceable symbol used to answer 503
    // "pricing provider unavailable", retryable, naming the provider rather than the row
    // the user can fix. The live case that found it is written up in
    // `docs/roadmap/pricing-identity.md`.
    let (pool, user) = db_with_user("an_unpriceable_symbol_is_a_422_that_names_the_symbol").await;
    let port_id = common::seed_portfolio(&pool, user, "Unpriceable", "USD").await;
    let asset = common::seed_asset(&pool, port_id, "GTQ1", "Siemens Gamesa").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 18.0, 0.0, "2024-01-02T00:00:00Z").await;
    // Deliberately no price rows. `MockYahoo` answers every symbol it is not registered
    // with the way Yahoo answers a ticker it does not know, so this is the production
    // response and not a stand-in for it.
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&to=2024-03-31&kinds=SOLD_LOT,OPEN_LOT,UNMATCHED"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::UnprocessableEntity, "a symbol with no price is not an outage");
    let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();

    assert_eq!(body["retryable"], false, "no number of retries makes Yahoo know a ticker it has never heard of");
    assert_eq!(body["missing_prices"], serde_json::json!(["GTQ1"]), "the message must name what is missing");
    assert_eq!(body["missing_prices_total"], 1);
    assert!(
        body["missing_rates"].as_array().unwrap().is_empty(),
        "a same-currency asset has no FX leg to fail"
    );
}

#[tokio::test]
async fn a_missing_fx_pair_is_a_422_that_names_the_pair_not_a_symbol() {
    // The pair is prefetched before the asset's own close, so a missing rate has to be
    // reported as a rate and must not arrive dressed as a missing price. The asset's
    // The asset's close is seeded to prove the ordering: the price is there, the rate is
    // not.
    let (pool, user) = db_with_user("a_missing_fx_pair_is_a_422_that_names_the_pair_not_a_symbol").await;
    let port_id = common::seed_portfolio(&pool, user, "FX Missing", "EUR").await;
    let asset = common::seed_asset_currency(&pool, port_id, "AAPL", "Apple", "USD").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 100.0, 0.0, "2024-01-02T00:00:00Z").await;
    common::seed_price(&pool, asset, day("2024-03-29"), "130.0").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&to=2024-03-31"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::UnprocessableEntity);
    let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();

    assert_eq!(body["retryable"], false);
    assert_eq!(body["missing_rates"], serde_json::json!([{"from": "USD", "to": "EUR"}]));
    assert_eq!(body["missing_rates_total"], 1);
    assert!(
        body["missing_prices"].as_array().unwrap().is_empty(),
        "the close was seeded; only the pair is missing"
    );
}

#[tokio::test]
async fn a_provider_outage_is_still_a_503_and_names_no_symbol() {
    // The other half of the split, through the route: the same fixture with no price, but
    // a provider that is *down* rather than one that has never heard of the symbol. If
    // this also became a 422, the report would tell the user their symbol is wrong while
    // the provider was merely unreachable — the mirror image of the bug the 422 fixes.
    let (pool, user) = db_with_user("a_provider_outage_is_still_a_503_and_names_no_symbol").await;
    let port_id = common::seed_portfolio(&pool, user, "Outage", "USD").await;
    let asset = common::seed_asset(&pool, port_id, "GTQ1", "Siemens Gamesa").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 18.0, 0.0, "2024-01-02T00:00:00Z").await;
    let yahoo = MockYahoo::unavailable();
    let client = Client::tracked(build_rocket_pricing(pool, user, yahoo.base_url()))
        .await
        .unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&to=2024-03-31&kinds=SOLD_LOT,OPEN_LOT,UNMATCHED"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::ServiceUnavailable, "a provider that is down is not a data answer");
    let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();

    assert_eq!(body["retryable"], true, "an outage is worth another click; a bad ticker is not");
    assert!(
        body["missing_prices"].as_array().unwrap().is_empty(),
        "an outage names no symbol — nothing was answered about any symbol"
    );
    assert!(
        body["error"]
            .as_str()
            .unwrap_or_default()
            .contains("503"),
        "the message must carry what the provider answered; got {}", body["error"]
    );
}

// --------------------------------------------------------------------------------------
// What cannot be tested here, and why
// --------------------------------------------------------------------------------------
//
// Two cases this file used to list as unwritable are now written:
// `an_unpriceable_symbol_is_a_422_that_names_the_symbol` and
// `a_missing_fx_pair_is_a_422_that_names_the_pair_not_a_symbol`. They were blocked on
// one thing — every construction site of `PricingError::NoData` is inside
// provider-response parsing, so with no provider seam a genuinely missing price was
// indistinguishable from an outage and the 422 could only be reached from a 200 that
// carried no rows. Yahoo's actual answer for an unknown symbol is a 404, so in practice
// that branch never fired. `classify_chart_failure` is what made it reachable: the 422
// path is not merely better-worded than the 503, it is the only one a real provider can
// now produce, and it is exercised through the route rather than pinned at the type.
//
// The outage side is written too: `a_provider_outage_is_still_a_503_and_names_no_symbol`
// above, on `MockYahoo::unavailable`, with the same split pinned at the service layer by
// `pricing_outage_test::a_provider_503_is_an_outage_rather_than_missing_data` and at the
// classifier by its own table (5xx, 429, and a 404 that does not carry Yahoo's envelope —
// which is what a proxy answers when the endpoint has moved — must all stay outages).
//
// What remains unwritable is a provider that refuses the connection. That is the one
// failure the mock cannot stand in for: a closed port never reaches response parsing, and
// `fetch_with_retry` would spend three backoff sleeps on it. Pinned instead by
// `the_deadline_fails_closed_instead_of_returning_a_partial_report` for the 503 body, its
// `retryable` flag, and the no-partial-payload rule.
//
// The shape of the 422 — `missing_prices`, `missing_rates`, both totals, the caps, and
// the pair-not-symbol rule — stays pinned by the validation-failure tests and
// `MissingItems` above, and the 422/503 mapping by `pricing_failure_status`.

#[tokio::test]
async fn a_closed_position_needs_no_close() {
    // The live failure. GTQ1 was sold in 2022 and the provider has never heard of the
    // symbol, so the dated report refused with `missing_prices` for a position that had
    // no open lot at all. The close it demanded would not have changed a figure.
    let (pool, user) = db_with_user("a_closed_position_needs_no_close").await;
    let port_id = common::seed_portfolio(&pool, user, "Closed", "USD").await;
    let asset = common::seed_asset(&pool, port_id, "GONE", "Gone Corp").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 100.0, 0.0, "2022-01-03T00:00:00Z").await;
    common::seed_transaction_at(&pool, asset, "SELL", 10.0, 150.0, 0.0, "2022-02-04T00:00:00Z").await;
    // No price rows at all: the offline mock answers 404 for every symbol.
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&from=2022-01-01&to=2022-12-31"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok, "a flat position must not need a live price");
    let report: serde_json::Value =
        serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();

    let totals = report["asset_totals"].as_array().unwrap();
    assert_eq!(totals.len(), 1);
    assert_eq!(totals[0]["symbol"], "GONE");
    assert_eq!(totals[0]["price_source"], serde_json::Value::Null, "nothing was priced");
    assert_eq!(totals[0]["price_date_used"], serde_json::Value::Null);
    assert_eq!(totals[0]["market_value"], "0");
    assert_eq!(totals[0]["cost_basis"], "0");
    assert_ne!(totals[0]["realized_cumulative"], "0", "the realized figure must survive");

    // The rollup is what a tax file repeats, and an asset-level assertion alone would
    // pass while the totals silently dropped the figure.
    assert_ne!(report["totals"]["realized_cumulative"], "0");
    assert_ne!(report["totals"]["realized_in_window"], "0");
}

#[tokio::test]
async fn a_window_ending_before_the_sale_still_refuses() {
    // D6 item 4. The same holding that now produces a report for a window ending after
    // the sale still refuses one ending before it, because there the position is open and
    // genuinely needs a mark. The existing guard is buy-only, so it cannot see a flatness
    // rule that treats "has sold at least once" as flat; this one can.
    //
    // The refusal is a property of the *selection* since `?kinds=`: asking for `OPEN_LOT`
    // asks for the mark, so the mark is what may be missing. The counterpart -- the same
    // window with the realized kinds answering without a close -- is
    // `a_realized_only_report_over_an_open_position_needs_no_close`.
    let (pool, user) = db_with_user("a_window_ending_before_the_sale_still_refuses").await;
    let port_id = common::seed_portfolio(&pool, user, "Half Sold", "USD").await;
    let asset = common::seed_asset(&pool, port_id, "GONE", "Gone Corp").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 100.0, 0.0, "2022-01-03T00:00:00Z").await;
    common::seed_transaction_at(&pool, asset, "SELL", 4.0, 150.0, 0.0, "2022-02-04T00:00:00Z").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&from=2022-01-01&to=2022-02-03&kinds=SOLD_LOT,OPEN_LOT,UNMATCHED"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::UnprocessableEntity, "6 units are still open on 2022-02-03");
    let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
    assert_eq!(body["missing_prices"], serde_json::json!(["GONE"]));
    assert_eq!(body["retryable"], false);
}

#[tokio::test]
async fn a_split_only_asset_is_flat_and_needs_no_close() {
    // D6 item 6. A SPLIT creates no lot and consumes none, so nothing is open and no close
    // is needed. No prices are seeded: with a reachable close today's code already emits
    // this shape, so a seeded fixture would pass before the change and prove nothing.
    //
    // `OPEN_LOT` is asked for by name, because the flat-position rule is about the mark: a
    // realized-only selection resolves no close whatever the position, so the default would
    // prove the wrong thing here.
    let (pool, user) = db_with_user("a_split_only_asset_is_flat_and_needs_no_close").await;
    let port_id = common::seed_portfolio(&pool, user, "Split Only", "USD").await;
    let asset = common::seed_asset(&pool, port_id, "SPLTT", "Split Only Corp").await;
    common::seed_transaction_at(&pool, asset, "SPLIT", 2.0, 1.0, 0.0, "2024-03-01T00:00:00Z").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&to=2024-06-30&kinds=SOLD_LOT,OPEN_LOT,UNMATCHED"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let report: serde_json::Value =
        serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();

    let totals = report["asset_totals"].as_array().unwrap();
    assert_eq!(totals.len(), 1);
    assert_eq!(totals[0]["symbol"], "SPLTT");
    assert_eq!(totals[0]["market_value"], "0");
    assert_eq!(totals[0]["price_source"], serde_json::Value::Null);
    assert!(report["rows"].as_array().unwrap().is_empty(), "nothing was sold and nothing is open");
}

#[tokio::test]
async fn an_unreachable_rate_does_not_turn_a_missing_price_into_a_missing_rate() {
    // D2's rule, stated as a guard: this payload is today's, and it must stay today's. The
    // seeding has two halves and both are required. The pair row near `to` satisfies the
    // route's prefetch (`stored_window_is_fresh` against the window end). No pair row near
    // the transaction date makes the probe's own `get_rate` miss the database and take the
    // offline mock's 404, which is what forces the probe to fail at all — with a fresh row
    // at the transaction date the probe would succeed and the ordinary open-asset branch
    // would answer instead, leaving this arm untested.
    let (pool, user) =
        db_with_user("an_unreachable_rate_does_not_turn_a_missing_price_into_a_missing_rate").await;
    let port_id = common::seed_portfolio(&pool, user, "Probe", "EUR").await;
    let asset = common::seed_asset_currency(&pool, port_id, "PROBE", "Probe Corp", "USD").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 100.0, 0.0, "2024-01-02T00:00:00Z").await;
    common::seed_rate(&pool, "USD", "EUR", day("2024-06-28"), "0.9000").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&to=2024-06-30&kinds=SOLD_LOT,OPEN_LOT,UNMATCHED"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::UnprocessableEntity);
    let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
    assert_eq!(body["missing_prices"], serde_json::json!(["PROBE"]), "the symbol, not the pair");
    assert_eq!(body["missing_rates"], serde_json::json!([]), "a missing price must not become a missing rate");
}

/// The CSV as `(header, rows)`. No fixture here contains a comma inside a cell.
fn parse_csv(body: &str) -> (Vec<&str>, Vec<Vec<&str>>) {
    let body = body.strip_prefix('\u{FEFF}').unwrap_or(body);
    let lines: Vec<&str> = body.trim_end_matches("\r\n").split("\r\n").collect();
    let header: Vec<&str> = lines[0].split(',').collect();
    let rows = lines[1..].iter().map(|l| l.split(',').collect()).collect();
    (header, rows)
}

fn csv_cell<'a>(header: &[&str], row: &'a [&'a str], column: &str) -> &'a str {
    let i = header.iter().position(|c| *c == column).unwrap_or_else(|| panic!("no {column} column"));
    row[i]
}

#[tokio::test]
async fn a_flat_foreign_asset_reports_no_provenance_and_converts_nothing_at_the_end() {
    // D3 applied across currencies: the close is reachable here (AAPL is seeded at
    // 2024-03-29, inside the window), so this asset arrives on the Ok path and its close
    // is discarded as well -- which is the point. A same-currency fixture would not show
    // it, because `fx_rate_date_used` is already null there.
    //
    // `fx_fixture` is shared with the open-position FX test and is NOT edited: it leaves 4
    // units open, and that test asserts market_value 468.0, cost_basis 348.0 and an
    // OPEN_LOT row of 4. The remaining 4 are sold here, on the fixture's own sell date --
    // a new date would fall outside `PRICE_WINDOW_FRESH_DAYS = 4` of the seeded pair rows
    // and turn this into a `missing_rates` failure.
    let (pool, user) = db_with_user("a_flat_foreign_asset_reports_no_provenance").await;
    let (port_id, asset) = fx_fixture(&pool, user).await;
    common::seed_transaction_at(&pool, asset, "SELL", 4.0, 130.0, 0.0, "2024-03-08T00:00:00Z").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&from=2024-01-01&to=2024-03-31&kinds=SOLD_LOT,OPEN_LOT,UNMATCHED"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let report: serde_json::Value =
        serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();

    let totals = &report["asset_totals"][0];
    assert_eq!(totals["fx_applied"], true, "the realized figures really are converted");
    assert_eq!(totals["fx_rate_date_used"], serde_json::Value::Null, "but nothing was marked");
    assert_eq!(totals["price_date_used"], serde_json::Value::Null);
    assert_eq!(totals["price_source"], serde_json::Value::Null);
    assert_eq!(totals["market_value"], "0");
    assert_eq!(totals["cost_basis"], "0");
    assert_ne!(totals["realized_cumulative"], "0");
}

#[tokio::test]
async fn a_flat_foreign_assets_csv_cells_are_empty_not_zero() {
    // A zero in these cells would be a fabricated close. The three provenance cells must be
    // empty on every row the flat foreign asset emits.
    let (pool, user) = db_with_user("a_flat_foreign_assets_csv_cells_are_empty_not_zero").await;
    let (port_id, asset) = fx_fixture(&pool, user).await;
    common::seed_transaction_at(&pool, asset, "SELL", 4.0, 130.0, 0.0, "2024-03-08T00:00:00Z").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?from=2024-01-01&to=2024-03-31&kinds=SOLD_LOT,OPEN_LOT,UNMATCHED&format=csv"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let body = resp.into_string().await.unwrap();
    let (header, rows) = parse_csv(&body);

    assert!(!rows.is_empty(), "the sell legs still emit rows");
    for row in &rows {
        assert_eq!(csv_cell(&header, row, "price_date_used"), "");
        assert_eq!(csv_cell(&header, row, "price_source"), "");
        assert_eq!(csv_cell(&header, row, "fx_rate_date_used"), "");
        // The pairing this change introduces: the realized legs were converted, nothing
        // was marked. A change that also dropped this cell would pass every other
        // assertion in this test.
        assert_eq!(csv_cell(&header, row, "fx_applied"), "true");
    }
}

#[tokio::test]
async fn a_probe_that_meets_an_outage_is_still_a_503() {
    // D2's probe arm enumerates `sqlx` and "everything else". A provider outage is not
    // "everything else": the close is a symbol the provider has never heard of (404 ->
    // NoData -> the probe runs at all), and the pair's provider is down (503). Reporting
    // that as `missing_prices` tells the user their ticker is wrong while the provider was
    // merely unreachable -- the mirror image of the bug the 422 exists for, and the arm
    // sixty lines above this one maps the same error to a 503.
    let (pool, user) = db_with_user("a_probe_that_meets_an_outage_is_still_a_503").await;
    let port_id = common::seed_portfolio(&pool, user, "Probe Outage", "EUR").await;
    let asset = common::seed_asset_currency(&pool, port_id, "PROBE", "Probe Corp", "USD").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 100.0, 0.0, "2024-01-02T00:00:00Z").await;
    // The pair is fresh at the window end, so the prefetch answers from the database and
    // no request happens before the probe. Nothing is stored near the transaction date, so
    // the probe's per-transaction `get_rate` goes outbound -- into the outage.
    common::seed_rate(&pool, "USD", "EUR", day("2024-06-28"), "0.9000").await;
    let yahoo = MockYahoo::serving_with_miss_overrides([], [
        (
            "USDEUR=X",
            "503 Service Unavailable",
            r#"{"chart":{"result":null,"error":{"code":"internal.server.error","description":"The service is temporarily unavailable"}}}"#,
        ),
    ]);
    let client = Client::tracked(build_rocket_pricing(pool, user, yahoo.base_url()))
        .await
        .unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&to=2024-06-30"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::ServiceUnavailable, "an outage is not a data answer");
    let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
    assert_eq!(body["retryable"], true);
    assert!(
        body["missing_prices"].as_array().unwrap().is_empty(),
        "an outage names no symbol; nothing was answered about any symbol"
    );
}

// ---------------------------------------------------------------------------
// The price call site asks for the resolved symbol (slice 1b, §5.4)
// ---------------------------------------------------------------------------
//
// The *stored* close belongs to the asset: `asset_prices` is keyed by `asset_id`, so an
// instrument has one history however many spellings name it, and the report reads it without
// looking at a symbol at all. The *provider* is still asked for a spelling — the resolved one
// when the asset has an identity row, the label when it does not — and that is the only place
// a symbol still decides anything. So the three tests here keep the pair apart rather than a
// key: the resolved one pins that a resolution does not change what the response names (and
// that the asset's own close is the one read), the unresolved one is the fallback, and the
// undated one is the same rule on the other endpoint. Until slice 2 gives an asset an ISIN, an
// asset with no identity row is every CSV-imported asset, so the fallback is the ordinary
// path, not an edge case.
//
// Which spelling is handed *to the provider* is asserted elsewhere, because no fixture can
// show it any more: `scripts/check_no_symbol_pricing.sh` reads the argument at every call site
// in `src/`, and `analytics_test::the_current_price_backfill_asks_the_provider_for_the_resolved_symbol`
// fails if the label is asked for.

#[tokio::test]
async fn a_resolved_asset_prices_from_its_provider_symbol_and_echoes_the_label() {
    // The whole point of 1b: the close comes from the provider's spelling of the instrument,
    // and the label the user typed is what the response still names.
    let (pool, user) = db_with_user("resolved_prices_by_provider_symbol").await;
    let port_id = common::seed_portfolio(&pool, user, "Resolved", "EUR").await;
    // EUR *and* the portfolio is EUR: a cross-currency asset would need a rate pair, and
    // this test is about which symbol the close is looked up under, nothing else.
    let asset = common::seed_asset_currency(&pool, port_id, "VWCE", "Vanguard", "EUR").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 100.0, 0.0, "2024-01-02T00:00:00Z").await;
    // The asset's own close. Keyed by the asset, so there is no second spelling to seed and
    // no way for the report to read another instrument's row: the discrimination the two
    // rows used to make (`VWCE` at 100 against `VWCE.DE` at 120) is now structural. What
    // this pins is the pair that is still two things — the *provider's* spelling is asked
    // for, and the *user's* label is what the response names.
    //
    // The spelling itself is asserted by `check_no_symbol_pricing.sh` and by
    // `analytics_test::the_current_price_backfill_asks_the_provider_for_the_resolved_symbol`;
    // the name promises it because it is the invariant, but a fixture cannot show it when
    // there is only one row per asset-date.
    common::seed_price(&pool, asset, day("2024-03-29"), "120.0").await;
    sqlx::query(
        "INSERT INTO asset_pricing_identity (asset_id, provider, provider_symbol, source)
         VALUES ($1,'openfigi','VWCE.DE','isin+venue')",
    )
    .bind(asset)
    .execute(&pool)
    .await
    .unwrap();

    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();
    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&to=2024-03-31&kinds=SOLD_LOT,OPEN_LOT,UNMATCHED"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let report: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
    // `dec_at`, not a string compare: the serialised scale is a rendering detail (1200.00),
    // and this assertion is about which close produced the figure. 1200, not 1000: the
    // `VWCE` row is what a label-keyed lookup would have read.
    assert_eq!(
        dec_at(&report["asset_totals"][0], "/market_value"),
        dec("1200"),
        "10 x 120, from VWCE.DE — not 10 x 100, which is what the VWCE row says"
    );
    assert_eq!(report["asset_totals"][0]["symbol"], "VWCE", "the label is still the label");
}

#[tokio::test]
async fn an_asset_with_no_resolution_still_prices_by_its_label() {
    // The guard the first test cannot be: absence of a resolution is a cache miss, and the
    // fallback is the label. Every CSV-imported asset is in this state until slice 2 gives
    // it an ISIN, so a change that required a resolution would break the whole import path
    // while the test above stayed green.
    let (pool, user) = db_with_user("unresolved_prices_by_label").await;
    let port_id = common::seed_portfolio(&pool, user, "Unresolved", "EUR").await;
    let asset = common::seed_asset_currency(&pool, port_id, "AAA", "A", "EUR").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 100.0, 0.0, "2024-01-02T00:00:00Z").await;
    common::seed_price(&pool, asset, day("2024-03-29"), "110.0").await;
    // No identity row: the ordinary state for a CSV-imported asset.
    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();
    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&to=2024-03-31&kinds=SOLD_LOT,OPEN_LOT,UNMATCHED"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let report: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
    assert_eq!(dec_at(&report["asset_totals"][0], "/market_value"), dec("1100"), "10 x 110, from the label");
}

#[tokio::test]
async fn a_close_cached_under_the_label_is_read_for_the_asset_that_fetched_it() {
    // Before the split, a close cached under one spelling was invisible to a report that
    // asked for another: `historical_prices` was keyed by the string, 1b wrote some closes
    // under the label and some under the resolved symbol, and one instrument carried two
    // histories. Keyed by the asset, the spelling stops mattering — the report asks the
    // provider for `AAA.DE` and reads the close the asset itself cached.
    let (pool, user) = db_with_user("a_close_cached_under_the_label_is_read_for_the_asset_that_fetched_it").await;
    let port_id = common::seed_portfolio(&pool, user, "Split key", "EUR").await;
    let asset = common::seed_asset_currency(&pool, port_id, "AAA", "A", "EUR").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 100.0, 0.0, "2024-01-02T00:00:00Z").await;
    common::seed_price(&pool, asset, day("2024-03-29"), "120.0").await;
    // A resolution to `AAA.DE`, so the provider is asked for a spelling the cached row never
    // mentions. The close above is keyed by the asset, which is why the two can still meet.
    sqlx::query(
        "INSERT INTO asset_pricing_identity (asset_id, provider, provider_symbol, source)
         VALUES ($1,'openfigi','AAA.DE','isin+venue')",
    )
    .bind(asset)
    .execute(&pool)
    .await
    .unwrap();

    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();
    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&to=2024-03-31&kinds=SOLD_LOT,OPEN_LOT,UNMATCHED"
        ))
        .dispatch()
        .await;
    let status = resp.status();
    let body = resp.into_string().await.unwrap();
    assert_eq!(status, Status::Ok, "{body}");
    let report: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        dec_at(&report["asset_totals"][0], "/market_value"),
        dec("1200"),
        "10 x 120, from the asset's own row, with the provider asked for AAA.DE"
    );
}

#[tokio::test]
async fn an_undated_summary_prices_a_resolved_asset_from_its_provider_symbol() {
    // The same wiring on the undated path, which is a different function with its own read
    // (`undated_summary`, `analytics.rs`). It cannot be left to the dated tests: this path
    // returns a zero and a 200 for a price it cannot get, so a regression here shows up as a
    // plausible-looking -100% position rather than as an error.
    //
    // The name promises the provider's spelling; the spelling is asserted by
    // `check_no_symbol_pricing.sh` and by
    // `analytics_test::the_current_price_backfill_asks_the_provider_for_the_resolved_symbol`.
    // What this pins is that the undated read finds the asset's own row at all.
    let (pool, user) = db_with_user("undated_prices_by_provider_symbol").await;
    let port_id = common::seed_portfolio(&pool, user, "Undated resolved", "EUR").await;
    let asset = common::seed_asset_currency(&pool, port_id, "VWCE", "Vanguard", "EUR").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 100.0, 0.0, "2024-01-02T00:00:00Z").await;
    // `get_price` answers from the asset's row for today only.
    common::seed_price(&pool, asset, Utc::now().date_naive(), "120.0").await;
    sqlx::query(
        "INSERT INTO asset_pricing_identity (asset_id, provider, provider_symbol, source)
         VALUES ($1,'openfigi','VWCE.DE','isin+venue')",
    )
    .bind(asset)
    .execute(&pool)
    .await
    .unwrap();

    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();
    let resp = client
        .get(format!("/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30"))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
    assert_eq!(dec_at(&body, "/total_portfolio_value"), dec("1200"), "10 x 120, from VWCE.DE");
    assert_eq!(body["assets"][0]["symbol"], "VWCE", "the label is still the label");
}

// --------------------------------------------------------------------------------------
// `?kinds=`: which row kinds a dated report answers with. The default is the realized pair,
// because an open lot at the window end is not a closed position and a tax report is about
// closed positions unless its caller says otherwise. The parameter filters **rows** and
// nothing else: the module's rule that a figure comes from the replay rather than from
// re-adding rendered cells is what makes these tests compare totals across selections.
// --------------------------------------------------------------------------------------

/// The window both kinds tests ask about, and the response body.
async fn kinds_report(client: &Client, port_id: i64, kinds: Option<&str>) -> serde_json::Value {
    let mut url = format!(
        "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&from=2024-01-01&to=2024-06-30"
    );
    if let Some(kinds) = kinds {
        url.push_str(&format!("&kinds={kinds}"));
    }
    let resp = client.get(url).dispatch().await;
    assert_eq!(resp.status(), Status::Ok, "{kinds:?}");
    serde_json::from_str(&resp.into_string().await.unwrap()).unwrap()
}

fn row_kinds(report: &serde_json::Value) -> Vec<String> {
    report["rows"].as_array().unwrap().iter()
        .map(|r| r["row_type"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn an_unasked_report_is_the_realized_kinds() {
    // HELDIT is bought 2024-02-01 and sold never, so it is open at the window end and its
    // market value is non-zero: the missing `OPEN_LOT` row below is the selection, not a
    // flat position. SOLDIT's June sell has an unmatched tail, so `UNMATCHED` stays in.
    let (pool, user) = db_with_user("an_unasked_report_is_the_realized_kinds").await;
    let (port_id, _, _) = fixture(&pool, user, "2024-06-28").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let report = kinds_report(&client, port_id, None).await;
    assert_eq!(report["context"]["kinds"], serde_json::json!(["SOLD_LOT", "UNMATCHED"]));

    let kinds = row_kinds(&report);
    assert!(kinds.contains(&"SOLD_LOT".to_string()), "{kinds:?}");
    assert!(kinds.contains(&"UNMATCHED".to_string()), "{kinds:?}");
    assert!(!kinds.contains(&"OPEN_LOT".to_string()), "an open lot is not a closed position: {kinds:?}");

    let held = report["asset_totals"].as_array().unwrap().iter()
        .find(|t| t["symbol"] == "HELDIT").expect("HELDIT");
    assert_eq!(held["market_value"], serde_json::Value::Null,
        "the mark was not asked for, and a zero would be a fabricated one");
    assert_eq!(held["unrealized_at_end"], serde_json::Value::Null);
    assert_ne!(dec_at(held, "/cost_basis"), Decimal::ZERO,
        "HELDIT is open at the window end: its basis needs no close and is still stated");
}

#[tokio::test]
async fn kinds_selects_the_rows_and_echoes_a_canonical_selection() {
    // Lowercase, duplicated and out of order on the wire; one selection, one echo, in
    // `RowKind::ALL` order -- so two spellings cannot produce two different artifacts.
    let (pool, user) = db_with_user("kinds_selects_the_rows_and_echoes_a_canonical_selection").await;
    let (port_id, _, _) = fixture(&pool, user, "2024-06-28").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let report = kinds_report(&client, port_id, Some("open_lot,SOLD_LOT,OPEN_LOT")).await;
    assert_eq!(report["context"]["kinds"], serde_json::json!(["SOLD_LOT", "OPEN_LOT"]));

    let kinds = row_kinds(&report);
    assert!(kinds.contains(&"OPEN_LOT".to_string()), "{kinds:?}");
    assert!(!kinds.contains(&"UNMATCHED".to_string()), "not asked for: {kinds:?}");
    assert!(kinds.iter().all(|k| k == "SOLD_LOT" || k == "OPEN_LOT"), "nothing else: {kinds:?}");

    // One kind alone, because a selector that quietly answered everything would pass the
    // test above.
    let only_open = kinds_report(&client, port_id, Some("OPEN_LOT")).await;
    assert!(only_open["rows"].as_array().unwrap().iter().all(|r| r["row_type"] == "OPEN_LOT"));
    assert!(!only_open["rows"].as_array().unwrap().is_empty(), "HELDIT is open at the window end");
}

#[tokio::test]
async fn selecting_kinds_moves_no_server_computed_total() {
    // The row selection is a projection, not an input to the arithmetic: the same window
    // answered with and without the open lots must report the same five figures. If a later
    // change ever derives a total from the emitted rows, this fails on the selection that
    // omits them.
    let (pool, user) = db_with_user("selecting_kinds_moves_no_server_computed_total").await;
    let (port_id, _, _) = fixture(&pool, user, "2024-06-28").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let realized_only = kinds_report(&client, port_id, None).await;
    let with_open = kinds_report(&client, port_id, Some("SOLD_LOT,OPEN_LOT,UNMATCHED")).await;

    // The three figures that need no mark are identical under both selections.
    for field in ["realized_in_window", "realized_cumulative", "cost_basis"] {
        assert_eq!(
            dec_at(&with_open, &format!("/totals/{field}")),
            dec_at(&realized_only, &format!("/totals/{field}")),
            "{field} must not depend on the row selection",
        );
    }
    assert_ne!(
        dec_at(&realized_only, "/totals/realized_in_window"), Decimal::ZERO,
        "the equality above must not be vacuous: something was realized in this window",
    );
    assert_ne!(
        dec_at(&realized_only, "/totals/cost_basis"), Decimal::ZERO,
        "and HELDIT is open, so the basis is a real figure",
    );

    // The two that need a mark are asked for or absent -- never zero, and never quietly
    // dropped from a rollup that would then understate the portfolio.
    for field in ["market_value", "unrealized_at_end"] {
        assert_eq!(
            realized_only["totals"][field], serde_json::Value::Null,
            "{field} is a mark and no mark was requested",
        );
        assert!(
            with_open["totals"][field].is_string(),
            "{field} is a number once OPEN_LOT is asked for, got {}",
            with_open["totals"][field],
        );
    }
    assert_ne!(
        dec_at(&with_open, "/totals/unrealized_at_end"), Decimal::ZERO,
        "and the marked figure is real: HELDIT is open and its price moved",
    );
}

#[tokio::test]
async fn kinds_refuses_a_token_it_cannot_honour() {
    // Refused, not repaired: a caller who typed `sold` and got a silently narrower file
    // would file it. Every message names `kinds` and lists the three accepted values.
    let (pool, user) = db_with_user("kinds_refuses_a_token_it_cannot_honour").await;
    let (port_id, _, _) = fixture(&pool, user, "2024-06-28").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let cases: Vec<(&str, &str, &str)> = vec![
        ("unknown token", "kinds=sold", "sold"),
        ("empty entry", "kinds=SOLD_LOT,,OPEN_LOT", "kinds"),
        ("empty value", "kinds=", "kinds"),
        ("only whitespace", "kinds=%20", "kinds"),
    ];
    for (label, query, expected) in cases {
        let resp = client
            .get(format!("/api/portfolios/{port_id}/tax-summary?from=2024-01-01&to=2024-06-30&{query}"))
            .dispatch()
            .await;
        assert_eq!(resp.status(), Status::UnprocessableEntity, "{label}");
        let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
        let error = body["error"].as_str().unwrap();
        assert!(error.contains(expected), "{label}: the body must name it, got {error}");
        assert!(error.contains("kinds"), "{label}: the parameter is `kinds`, got {error}");
        assert!(
            error.contains("SOLD_LOT") && error.contains("OPEN_LOT") && error.contains("UNMATCHED"),
            "{label}: the message lists the accepted values, got {error}",
        );
        assert_eq!(body["missing_prices"], serde_json::json!([]), "{label}");
    }
}

#[tokio::test]
async fn kinds_without_a_window_is_a_422_that_names_kinds() {
    // The undated answer is the legacy summary, which has no row kinds. Accepting the
    // parameter there would promise a selection that does not exist -- the same reason
    // `format=csv` needs a window.
    let (pool, user) = db_with_user("kinds_without_a_window_is_a_422_that_names_kinds").await;
    let (port_id, _, _) = fixture(&pool, user, "2024-06-28").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!("/api/portfolios/{port_id}/tax-summary?kinds=SOLD_LOT"))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::UnprocessableEntity);
    let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
    let error = body["error"].as_str().unwrap();
    assert!(error.contains("kinds"), "{error}");
    assert!(error.contains("from") && error.contains("to"), "it says what a window is: {error}");
}

#[tokio::test]
async fn a_realized_only_report_over_an_open_position_needs_no_close() {
    // The seam this closes. Before `?kinds=`, an open position with no close was a 422
    // whatever the caller wanted, because the report always marked the position. A realized
    // selection carries no mark, so it must not need the price that produces one: the same
    // fixture and window as `a_window_ending_before_the_sale_still_refuses` answer 200 here.
    //
    // No prices are seeded at all, so a pass here cannot be the freshness cache answering.
    let (pool, user) = db_with_user("a_realized_only_report_over_an_open_position_needs_no_close").await;
    let port_id = common::seed_portfolio(&pool, user, "Half Sold", "USD").await;
    let asset = common::seed_asset(&pool, port_id, "GONE", "Gone Corp").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 100.0, 0.0, "2022-01-03T00:00:00Z").await;
    common::seed_transaction_at(&pool, asset, "SELL", 4.0, 150.0, 0.0, "2022-02-04T00:00:00Z").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&from=2022-01-01&to=2022-02-03"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok, "a realized selection asks for no mark, so it needs no close");
    let report: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();

    let totals = &report["asset_totals"][0];
    assert_eq!(totals["market_value"], serde_json::Value::Null);
    assert_eq!(totals["unrealized_at_end"], serde_json::Value::Null);
    assert_eq!(totals["price_date_used"], serde_json::Value::Null);
    assert_eq!(totals["price_source"], serde_json::Value::Null);
    // 10 bought, nothing sold by the window's end, so 10 units x 100 are open, and the basis
    // is arithmetic over recorded transactions rather than a price.
    assert_eq!(dec_at(totals, "/cost_basis"), dec("1000.0"));

    // No sell is inside this window (the sale is dated after `to`), so the realized
    // selection is a header-only report with the asset's figures beside it: exactly the
    // shape that used to be unreachable.
    assert!(report["rows"].as_array().unwrap().is_empty(), "{:?}", report["rows"]);

    // And the CSV is the same payload: header-only like the JSON, and still declaring the
    // mark columns even though this report carries no mark. The empty-cell contract itself
    // is asserted in `report_csv_test.rs::the_default_file_is_the_realized_kinds`, where
    // the fixture does emit a row.
    let csv = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&from=2022-01-01&to=2022-02-03&format=csv"
        ))
        .dispatch()
        .await;
    assert_eq!(csv.status(), Status::Ok);
    let body = csv.into_string().await.unwrap();
    let (header, rows) = parse_csv(&body);
    assert!(rows.is_empty(), "header only, like the JSON");
    // The header is still the full contract even with no data row, so the columns exist.
    for column in ["asset_market_value", "asset_unrealized_at_end", "asset_cost_basis"] {
        assert!(header.contains(&column), "{column} must still be declared");
    }
}

#[tokio::test]
async fn a_realized_only_foreign_holding_resolves_no_valuation_rate() {
    // A realized-only selection asks for no mark, so it must not resolve the window-end
    // (valuation-date) rate either: that rate converts the open lots' market value, and
    // there is no market value in this report. A foreign holding's *realized* legs are
    // still converted at their own transaction dates, so `fx_applied` stays true and the
    // pair is still required -- only the window-end conversion is gone.
    //
    // No asset close is seeded at all. The first request proves the realized-only report
    // answers without one; the second asks for `OPEN_LOT` and proves the price really is
    // missing, so the 200 cannot be a defaulted or cached close.
    let (pool, user) = db_with_user("a_realized_only_foreign_holding_resolves_no_valuation_rate").await;
    let port_id = common::seed_portfolio(&pool, user, "FX Realized", "EUR").await;
    let asset = common::seed_asset_currency(&pool, port_id, "AAPL", "Apple", "USD").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 100.0, 0.0, "2024-01-02T00:00:00Z").await;
    common::seed_transaction_at(&pool, asset, "SELL", 4.0, 130.0, 0.0, "2024-03-08T00:00:00Z").await;

    // The buy- and sell-date rows convert the realized legs at their own dates; the
    // 2024-03-28 row is the one a valuation-date lookup would have used for
    // `to = 2024-03-31`. The response must not name that one: it belongs to a mark nobody
    // asked for. Seeded close to the window end so the pair is fresh for the prefetch.
    common::seed_rate(&pool, "USD", "EUR", day("2024-01-02"), "0.8700").await;
    common::seed_rate(&pool, "USD", "EUR", day("2024-03-08"), "0.9125").await;
    common::seed_rate(&pool, "USD", "EUR", day("2024-03-28"), "0.9000").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&from=2024-01-01&to=2024-03-31"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok, "a realized-only report needs no close");
    let report: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();

    let totals = &report["asset_totals"][0];
    assert_eq!(totals["fx_applied"], true, "the realized legs are converted");
    assert_eq!(totals["market_value"], serde_json::Value::Null);
    assert_eq!(totals["unrealized_at_end"], serde_json::Value::Null);
    assert_eq!(totals["price_date_used"], serde_json::Value::Null);
    assert_eq!(totals["price_source"], serde_json::Value::Null);
    assert_eq!(
        totals["fx_rate_date_used"], serde_json::Value::Null,
        "no mark was wanted, so no window-end rate date may be echoed",
    );
    assert_ne!(
        dec_at(totals, "/cost_basis"), Decimal::ZERO,
        "the open position's basis is arithmetic, and needs no price or valuation date",
    );
    assert_ne!(
        dec_at(totals, "/realized_in_window"), Decimal::ZERO,
        "the realized legs are still converted at their own transaction dates",
    );
    // The default selection answered the sale and nothing about the open position.
    let kinds: Vec<&str> = report["rows"].as_array().unwrap().iter()
        .map(|r| r["row_type"].as_str().unwrap()).collect();
    assert!(kinds.contains(&"SOLD_LOT"), "{kinds:?}");
    assert!(!kinds.contains(&"OPEN_LOT"), "{kinds:?}");

    // The mark is what `OPEN_LOT` buys: asking for it asks for the close, and none exists.
    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&from=2024-01-01&to=2024-03-31&kinds=SOLD_LOT,OPEN_LOT,UNMATCHED"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::UnprocessableEntity, "OPEN_LOT asks for the missing close");
}

#[tokio::test]
async fn a_realized_only_foreign_holding_needs_no_fresh_window_end_rate() {
    // A realized-only selection resolves no mark, so only transaction-date FX rates are
    // needed. The prefetch must not demand a fresh rate near `window.to`: this fixture
    // stores rates exactly on the buy and sell dates, but the window ends 23 days after
    // the latest one. Prefetching through `window.to` saw the pair as stale and asked the
    // unavailable provider, turning a fully-cached holding into a 503.
    let (pool, user) = db_with_user("a_realized_only_foreign_holding_needs_no_fresh_window_end_rate").await;
    let port_id = common::seed_portfolio(&pool, user, "FX Realized Tail", "EUR").await;
    let asset = common::seed_asset_currency(&pool, port_id, "AAPL", "Apple", "USD").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 100.0, 0.0, "2024-01-02T00:00:00Z").await;
    common::seed_transaction_at(&pool, asset, "SELL", 4.0, 130.0, 0.0, "2024-03-08T00:00:00Z").await;
    common::seed_rate(&pool, "USD", "EUR", day("2024-01-02"), "0.8700").await;
    common::seed_rate(&pool, "USD", "EUR", day("2024-03-08"), "0.9125").await;

    let yahoo = MockYahoo::unavailable();
    let client = Client::tracked(build_rocket_pricing(pool, user, yahoo.base_url()))
        .await
        .unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&from=2024-01-01&to=2024-03-31"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok, "cached transaction-date rates answer without the provider");
    assert!(yahoo.paths().is_empty(), "no provider call for a valuation-date rate nobody asked for");

    let report: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
    let totals = &report["asset_totals"][0];
    assert_eq!(totals["fx_applied"], true, "the realized legs are converted");
    assert_eq!(totals["fx_rate_date_used"], serde_json::Value::Null);
    assert_eq!(totals["market_value"], serde_json::Value::Null);
    assert_eq!(
        dec_at(totals, "/cost_basis"), dec("522.0000"),
        "6 open units at 100 * 0.8700 are 522 in EUR",
    );
    assert_eq!(
        dec_at(totals, "/realized_in_window"), dec("126.5000"),
        "4 units sold at 130 * 0.9125 minus 4 * 87.0000 is 126.5 in EUR",
    );
}
