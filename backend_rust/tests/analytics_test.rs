mod common;

use common::{
    build_rocket,
    build_rocket_pricing,
    db_with_user,
    seed_asset,
    seed_daily_prices,
    seed_portfolio,
    seed_price,
    seed_split_sync,
    seed_transaction,
    seed_transaction_at,
    MockYahoo,
};
use chrono::{Datelike, NaiveDate, Utc};
use rocket::http::Status;
use rocket::local::asynchronous::Client;
use backend_rust::db::DbPool;
use rust_decimal::Decimal;

#[tokio::test]
async fn test_tax_summary_empty_portfolio() {
    let (pool, user) = db_with_user("test_tax_summary_empty_portfolio").await;
    let port_id = seed_portfolio(&pool, user, "Empty Tax", "USD").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let resp = client.get(format!("/api/portfolios/{}/tax-summary?strategy=FIFO&threshold_days=30", port_id)).dispatch().await;
    assert_eq!(resp.status(), Status::Ok);
    let body_str = resp.into_string().await.unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body_str).unwrap();
    assert_eq!(parsed["assets"], serde_json::json!([]));
}

#[tokio::test]
async fn test_tax_summary_with_assets_fifo() {
    let (pool, user) = db_with_user("test_tax_summary_with_assets_fifo").await;
    let port_id = seed_portfolio(&pool, user, "FIFO Tax", "USD").await;
    let asset_id = seed_asset(&pool, port_id, "AAPL", "Apple").await;
    seed_transaction(&pool, asset_id, "BUY", 100.0, 150.0, 0.0).await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let resp = client.get(format!("/api/portfolios/{}/tax-summary?strategy=FIFO&threshold_days=30", port_id)).dispatch().await;
    assert_eq!(resp.status(), Status::Ok);
    let body_str = resp.into_string().await.unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body_str).unwrap();
    assert_eq!(parsed["strategy"], "FIFO");
    assert_eq!(parsed["assets"].as_array().unwrap().len(), 1);
    // Verify individual asset summary fields
    let asset = &parsed["assets"][0];
    assert_eq!(asset["symbol"], "AAPL");
    assert_eq!(asset["current_shares"], "100.0");
    // Price-derived fields are dynamic (live quote) but must serialize as strings
    assert!(asset["market_value"].is_string());
    assert!(asset["unrealized_pnl"].is_string());
    assert_eq!(asset["realized_pnl"], "0");
    assert!(asset["tax_lots"].is_array());
    // Verify tax lot data is present
    let lots = asset["tax_lots"].as_array().unwrap();
    assert_eq!(lots.len(), 1);
    let lot = &lots[0];
    assert!(lot["buy_date"].is_string());
    assert_eq!(lot["buy_price"], "150.0");
    assert_eq!(lot["original_qty"], "100.0");
    assert_eq!(lot["remaining_qty"], "100.0");
}

#[tokio::test]
async fn test_tax_summary_with_assets_lifo() {
    let (pool, user) = db_with_user("test_tax_summary_with_assets_lifo").await;
    let port_id = seed_portfolio(&pool, user, "LIFO Tax", "USD").await;
    let asset_id = seed_asset(&pool, port_id, "GOOGL", "Google").await;
    seed_transaction(&pool, asset_id, "BUY", 50.0, 200.0, 0.0).await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let resp = client.get(format!("/api/portfolios/{}/tax-summary?strategy=LIFO&threshold_days=30", port_id)).dispatch().await;
    assert_eq!(resp.status(), Status::Ok);
    let body_str = resp.into_string().await.unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body_str).unwrap();
    assert_eq!(parsed["strategy"], "LIFO");
    assert_eq!(parsed["assets"].as_array().unwrap().len(), 1);
    let asset = &parsed["assets"][0];
    assert_eq!(asset["symbol"], "GOOGL");
}

#[tokio::test]
async fn test_tax_summary_404() {
    let (pool, user) = db_with_user("test_tax_summary_404").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let resp = client.get("/api/portfolios/9999/tax-summary?strategy=FIFO&threshold_days=30").dispatch().await;
    assert_eq!(resp.status(), Status::NotFound);
}

#[tokio::test]
async fn test_performance_404() {
    let (pool, user) = db_with_user("test_performance_404").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let resp = client.get("/api/portfolios/9999/performance").dispatch().await;
    assert_eq!(resp.status(), Status::NotFound);
}

#[tokio::test]
async fn test_performance_endpoint_fields() {
    let (pool, user) = db_with_user("test_performance_endpoint_fields").await;
    let port_id = seed_portfolio(&pool, user, "Perf Fields", "USD").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let resp = client.get(format!("/api/portfolios/{}/performance", port_id)).dispatch().await;
    assert_eq!(resp.status(), Status::Ok);
    let body_str = resp.into_string().await.unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body_str).unwrap();
    // Verify metrics fields exist
    let metrics = &parsed["metrics"];
    assert!(metrics.get("volatility").is_some());
    assert!(metrics.get("sharpe_ratio").is_some());
    assert!(metrics.get("beta").is_some());
    assert!(metrics.get("portfolio_value").is_some());
    // Verify history is an array
    assert!(parsed["history"].is_array());
    // Verify correlation_matrix exists
    assert!(parsed.get("correlation_matrix").is_some());
}

#[tokio::test]
async fn test_performance_endpoint() {
    let (pool, user) = db_with_user("test_performance_endpoint").await;
    let port_id = seed_portfolio(&pool, user, "Perf Test", "USD").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let resp = client.get(format!("/api/portfolios/{}/performance", port_id)).dispatch().await;
    assert_eq!(resp.status(), Status::Ok);
    let body_str = resp.into_string().await.unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body_str).unwrap();
    assert!(parsed.get("metrics").is_some());
    assert!(parsed.get("history").is_some());
}

#[tokio::test]
async fn test_performance_value_reflects_split_transaction() {
    let (port_id, pool, user, _today) = seeded_performance_fixture("test_performance_value_reflects_split_transaction").await;

    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let resp = client.get(format!("/api/portfolios/{}/performance", port_id)).dispatch().await;
    assert_eq!(resp.status(), Status::Ok);
    let body_str = resp.into_string().await.unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body_str).unwrap();
    let metrics = &parsed["metrics"];
    let value = metrics.get("portfolio_value").unwrap().as_str().unwrap();
    // 100 shares before a 2:1 split become 200; the final value at the split-adjusted
    // price of 50.0 is 200 * 50 = 10000, not 100 * 50 = 5000.
    assert_eq!(value.parse::<f64>().unwrap(), 10000.0);
}

/// The shared performance fixture: a USD portfolio holding one asset that had a 2:1
/// split, a split-adjusted close of 50.0 seeded from a year before the first BUY
/// through today, and `split_sync` pinned so the route's split fetch stays offline.
///
/// The seed skips Saturdays and Sundays deliberately: seeding every date leaves no
/// calendar gap, so the non-trading-day path is never exercised. With the provider
/// fallback gone this seed is the only thing keeping these two tests offline, and the
/// gaps are what make that claim mean something. Today is the one weekend day still
/// seeded, because the endpoint reports the portfolio value as of today and the
/// fixture has to cover the date it reads.
async fn seeded_performance_fixture(caller: &str) -> (i64, DbPool, i64, NaiveDate) {
    let (pool, user) = db_with_user(caller).await;
    let port_id = seed_portfolio(&pool, user, "Perf Split", "USD").await;
    let asset_id = seed_asset(&pool, port_id, "SPLITINTTEST", "Split Int").await;

    let today = Utc::now().date_naive();
    let split_date = NaiveDate::from_ymd_opt(2024, 6, 1).unwrap();
    let buy_date = NaiveDate::from_ymd_opt(2024, 1, 10).unwrap();
    let start_date = buy_date - chrono::Duration::days(365);

    sqlx::query_as::<_, (i64,)>(
        "INSERT INTO transactions (asset_id, type, quantity, price, fee, date, provenance_portfolio_id) VALUES ($1, 'BUY', $2, $3, '0', $4, (SELECT portfolio_id FROM assets WHERE id = $1)) RETURNING id"
    )
    .bind(asset_id)
    .bind("100.0")
    .bind("100.0")
    .bind(buy_date.and_hms_opt(0, 0, 0).unwrap().and_utc())
    .fetch_one(&pool)
    .await
    .unwrap();

    sqlx::query_as::<_, (i64,)>(
        "INSERT INTO transactions (asset_id, type, quantity, price, fee, date, provenance_portfolio_id) VALUES ($1, 'SPLIT', $2, $3, '0', $4, (SELECT portfolio_id FROM assets WHERE id = $1)) RETURNING id"
    )
    .bind(asset_id)
    .bind("2.0")
    .bind("1.0")
    .bind(split_date.and_hms_opt(0, 0, 0).unwrap().and_utc())
    .fetch_one(&pool)
    .await
    .unwrap();

    // Seed split-adjusted (continuous) prices so the engine uses them instead of a
    // live Yahoo fetch, and throttle split sync for this symbol so no network is hit.
    // Keyed by the asset: the spelling is not part of a close's key, so there is one
    // history for this fixture's asset and no symbol to keep in step.
    let mut curr = start_date;
    while curr <= today {
        let weekday = curr.weekday();
        let is_weekend = weekday == chrono::Weekday::Sat || weekday == chrono::Weekday::Sun;
        if !is_weekend || curr == today {
            sqlx::query(
                "INSERT INTO asset_prices (asset_id, date, close_price) VALUES ($1, $2, $3)
                     ON CONFLICT(asset_id, date) DO UPDATE SET close_price = excluded.close_price",
            )
            .bind(asset_id)
            .bind(curr)
            .bind("50.0")
            .execute(&pool)
            .await
            .unwrap();
        }
        match curr.succ_opt() {
            Some(next) => curr = next,
            None => break,
        }
    }
    seed_split_sync(&pool, asset_id).await;

    (port_id, pool, user, today)
}

#[tokio::test]
async fn performance_resolves_a_weekend_from_the_prior_weekday_close() {
    // Review Focus 2 through the route rather than the helper: the seeded series has
    // no weekend rows, so a weekend in the window must be answered by Friday's close
    // rather than a hole or a network call.
    let (port_id, pool, user, _today) = seeded_performance_fixture("performance_resolves_a_weekend_from_the_prior_weekday_close").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();
    let resp = client
        .get(format!("/api/portfolios/{}/performance", port_id))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let body: serde_json::Value = resp.into_json().await.unwrap();
    let history = body["history"].as_array().unwrap();
    assert!(
        !history.is_empty(),
        "performance history must be populated from the gapped seed"
    );

    // The endpoint reports weekly points, each one its week's last day with a value.
    // The week holding the first BUY starts Monday 2024-01-08 and has no close on the
    // 13th or the 14th, so its point is Friday the 12th: 200 split-adjusted shares at
    // 50.0. If a weekend hole propagated instead, the point would be dated the 14th
    // and worth nothing.
    let buy_week = history
        .iter()
        .find(|week| week["date"].as_str() == Some("2024-01-12"))
        .expect("the week holding the first BUY must report Friday's close");
    assert_eq!(buy_week["value"].as_str().unwrap().parse::<f64>().unwrap(), 10000.0);
}

#[tokio::test]
async fn a_lot_reports_the_quantity_that_was_bought_and_the_buy_it_came_from() {
    // Before this change `original_qty` and `remaining_qty` are both the already
    // decremented quantity, so the Holdings table prints the same number twice and the
    // originally-bought quantity is not recoverable from the response at all.
    //
    // Both seeds are load-bearing for hermeticity: `get_price` answers from today's row
    // instead of fetching, and `sync_splits_for_asset` returns on its cache check
    // instead of fetching. Neither call is mocked, so without them this test hits the
    // network and takes seconds.
    let (pool, user) = db_with_user("a_lot_reports_the_quantity_that_was_bought_and_the_buy_it_came_from").await;
    let port_id = seed_portfolio(&pool, user, "Lot qty", "USD").await;
    let asset_id = seed_asset(&pool, port_id, "LOTQTY", "Lot qty").await;
    let buy = seed_transaction_at(&pool, asset_id, "BUY", 60.0, 100.0, 0.0, "2024-01-01T00:00:00Z").await;
    seed_transaction_at(&pool, asset_id, "SELL", 20.0, 130.0, 0.0, "2024-12-01T00:00:00Z").await;
    seed_price(&pool, asset_id, Utc::now().date_naive(), "110.0").await;
    seed_split_sync(&pool, asset_id).await;

    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();
    let resp = client
        .get(format!("/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30"))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
    let lot = &body["assets"][0]["tax_lots"][0];

    assert_eq!(lot["buy_transaction_id"], buy, "the lot must name the buy it came from");
    assert_eq!(lot["original_qty"], "60.0", "60 were bought");
    assert_eq!(lot["remaining_qty"], "40.0", "20 were sold");
}

#[tokio::test]
async fn a_split_scales_the_original_quantity_alongside_the_remaining_one() {
    // `original_qty` exists to be reconciled against a ledger a person is reading, and a
    // split is the case that would silently break that: scaling only `qty` would leave
    // `original_qty` reporting 60 pre-split shares next to 80 post-split ones, so the two
    // columns would be in different units and the ratio between them would be wrong by
    // the split factor. Both must move together (tax_engine.rs, SPLIT branch).
    //
    // Split ratio is quantity : price (shares after : shares before), so 2.0 / 1.0 is 2:1.
    let (pool, user) = db_with_user("a_split_scales_the_original_quantity_alongside_the_remaining_one").await;
    let port_id = seed_portfolio(&pool, user, "Lot split", "USD").await;
    let asset_id = seed_asset(&pool, port_id, "LOTSPLIT", "Lot split").await;
    seed_transaction_at(&pool, asset_id, "BUY", 60.0, 100.0, 0.0, "2024-01-01T00:00:00Z").await;
    seed_transaction_at(&pool, asset_id, "SELL", 20.0, 130.0, 0.0, "2024-06-01T00:00:00Z").await;
    seed_transaction_at(&pool, asset_id, "SPLIT", 2.0, 1.0, 0.0, "2024-09-01T00:00:00Z").await;
    seed_price(&pool, asset_id, Utc::now().date_naive(), "110.0").await;
    seed_split_sync(&pool, asset_id).await;

    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();
    let resp = client
        .get(format!("/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30"))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
    let lot = &body["assets"][0]["tax_lots"][0];

    // 60 bought and 20 sold pre-split, then everything doubles: 120 opened, 80 left.
    assert_eq!(lot["original_qty"], "120.0", "60 bought, doubled by a 2:1 split");
    assert_eq!(lot["remaining_qty"], "80.0", "40 left after the sell, doubled by the split");
}

/// The `(date, value)` pairs `GET /performance` reports, parsed out of the weekly
/// history it serialises.
async fn weekly_series(client: &Client, portfolio_id: i64) -> Vec<(NaiveDate, Decimal)> {
    let resp = client
        .get(format!("/api/portfolios/{portfolio_id}/performance"))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let body: serde_json::Value = resp.into_json().await.unwrap();
    body["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|week| {
            (
                NaiveDate::parse_from_str(week["date"].as_str().unwrap(), "%Y-%m-%d").unwrap(),
                week["value"].as_str().unwrap().parse::<Decimal>().unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_resolved_asset_produces_the_same_series_as_one_priced_by_its_label() {
    // The failure this exists for: the argument handed to the price read and the key
    // `price_map` is written under were once one variable, while the series is *read* with
    // `asset.symbol`. Hoist that join again and the write lands under a spelling the read
    // never asks for, so every lookup misses; the miss is `.unwrap_or(Decimal::ZERO)`.
    // Nothing warns: `has_prices` still sees the symbol in the map, and the current-price
    // backfill then fills the series from today's quote — which is why the seed below moves
    // today's close up, so a recovered series is a flat 1200 against this portfolio's
    // 1100-then-1200 instead of an indistinguishable match.
    //
    // Two portfolios, identical except that one asset is resolved (its fetch is for `RES.DE`)
    // and the other is not (its fetch is for its own label). Same instrument, same closes, so
    // the two series must agree.
    let (pool, user) = db_with_user("a_resolved_asset_produces_the_same_series_as_one_priced_by_its_label").await;
    let buy_day = NaiveDate::from_ymd_opt(2024, 1, 2).unwrap();
    let buy_date = "2024-01-02T00:00:00Z";
    // The window the engine asks for opens a year before the first transaction and ends
    // today, and the pricing layer answers from the database only when the newest stored
    // row is within `PRICE_WINDOW_FRESH_DAYS` of the end. So the seed is dense and runs
    // from the window's start to today; a gap in either place reaches the provider.
    let seeded_from = (buy_day - chrono::Duration::days(365)).to_string();
    let today_date = Utc::now().date_naive();
    let today = today_date.to_string();

    let labelled = seed_portfolio(&pool, user, "Series label", "USD").await;
    let labelled_asset = seed_asset(&pool, labelled, "PLAIN", "Priced by its label").await;
    seed_transaction_at(&pool, labelled_asset, "BUY", 10.0, 100.0, 0.0, buy_date).await;
    seed_daily_prices(&pool, labelled_asset, &seeded_from, &today, "110.0").await;
    seed_price(&pool, labelled_asset, today_date, "120.0").await;

    let resolved = seed_portfolio(&pool, user, "Series resolved", "USD").await;
    let resolved_asset = seed_asset(&pool, resolved, "RES", "Priced by its provider symbol").await;
    seed_transaction_at(&pool, resolved_asset, "BUY", 10.0, 100.0, 0.0, buy_date).await;
    // The same closes for the second asset. They used to be seeded under the provider's
    // spelling, `RES.DE`, with the label's own rows seeded at a different close; a close
    // belongs to the asset now, so that second history cannot exist. What is left to pin is
    // the map's key: `price_map` is written under `asset.symbol` and read under
    // `asset.symbol`, and a write keyed by the spelling the fetch asked for (`RES.DE`) misses
    // silently. The window seeded here is fresh at its end, so the read is answered from the
    // database: no provider call happens, and nothing here writes a row under a spelling —
    // that seam is the provider tail's, and it is pinned in `fx_pricing_test.rs`.
    seed_daily_prices(&pool, resolved_asset, &seeded_from, &today, "110.0").await;
    seed_price(&pool, resolved_asset, today_date, "120.0").await;
    sqlx::query(
        "INSERT INTO asset_pricing_identity (asset_id, provider, provider_symbol, source) \
         VALUES ($1, 'openfigi', 'RES.DE', 'isin+venue')",
    )
    .bind(resolved_asset)
    .execute(&pool)
    .await
    .unwrap();

    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();
    let labelled_series = weekly_series(&client, labelled).await;
    let resolved_series = weekly_series(&client, resolved).await;

    assert_eq!(
        resolved_series, labelled_series,
        "the same instrument and the same closes must report the same series"
    );

    // The weeks before the first buy hold no position and are zero in both portfolios,
    // so they cannot tell the two apart. From the buy onward is exactly the stretch a
    // fetch keyed one way and read another turns into zeros.
    let mut priced_weeks = 0;
    for (date, value) in &resolved_series {
        if *date < buy_day {
            continue;
        }
        assert!(
            *value > Decimal::ZERO,
            "no silent zeros: the resolved asset reports {value} for the week of {date}"
        );
        priced_weeks += 1;
    }
    assert!(priced_weeks > 0, "the seed must report weeks from the first buy onward");
}

/// A close and no timestamps: the provider answered the latest quote, and the dated
/// range request parses to nothing. That is what makes the current-price backfill
/// reachable — a close stored for today would make the window fresh instead.
const LATEST_QUOTE_ONLY: &str =
    r#"{"chart":{"result":[{"timestamp":[],"indicators":{"quote":[{"close":[42.50]}]}}],"error":null}}"#;

#[tokio::test]
async fn a_window_that_stops_short_still_prices_a_resolved_asset_from_the_stored_closes() {
    // The price read's error arm is the path a provider outage takes, and it has its own
    // rule: serve the stored window rather than collapse to zero. It must read the symbol
    // the fetch asked for. Keyed to the label it only *reads* differently once the asset is
    // resolved, and then a resolved asset falls back to no closes at all and the series is
    // zeros — no warning that the fallback did nothing.
    //
    // The closes stop seven days short of today, beyond `PRICE_WINDOW_FRESH_DAYS`, so
    // `get_historical_prices` asks the provider, the 404 mock answers `NoData`, and the
    // fallback is what prices the portfolio. Stopping short also keeps this test honest
    // about the map's key: a mis-keyed insert leaves the map empty here, and there is no
    // close for today with which the current-price backfill could paper over it.
    let (pool, user) = db_with_user("a_window_that_stops_short_still_prices_a_resolved_asset_from_the_stored_closes").await;
    let buy_day = NaiveDate::from_ymd_opt(2024, 1, 2).unwrap();
    let last_seeded = Utc::now().date_naive() - chrono::Duration::days(7);
    let seeded_from = (buy_day - chrono::Duration::days(365)).to_string();

    let port_id = seed_portfolio(&pool, user, "Stale window", "USD").await;
    let asset_id = seed_asset(&pool, port_id, "RES", "Priced by its provider symbol").await;
    seed_transaction_at(&pool, asset_id, "BUY", 10.0, 100.0, 0.0, "2024-01-02T00:00:00Z").await;
    seed_daily_prices(&pool, asset_id, &seeded_from, &last_seeded.to_string(), "110.0").await;
    sqlx::query(
        "INSERT INTO asset_pricing_identity (asset_id, provider, provider_symbol, source) \
         VALUES ($1, 'openfigi', 'RES.DE', 'isin+venue')",
    )
    .bind(asset_id)
    .execute(&pool)
    .await
    .unwrap();

    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();
    let series = weekly_series(&client, port_id).await;

    // Bounded at the last stored close: past it there is no price in either the database
    // or the provider, so the trailing week is legitimately zero.
    let mut priced_weeks = 0;
    for (date, value) in &series {
        if *date < buy_day || *date > last_seeded {
            continue;
        }
        assert_eq!(
            *value,
            "1100.00".parse::<Decimal>().unwrap(),
            "the week of {date} must be priced from the stored close the fallback reads"
        );
        priced_weeks += 1;
    }
    assert!(priced_weeks > 0, "the seed must report weeks from the first buy to the last stored close");
}

#[tokio::test]
async fn the_current_price_backfill_asks_the_provider_for_the_resolved_symbol() {
    // The backfill that runs when a symbol has no closes in the window is the third site
    // in `calculate_portfolio_performance` that names a symbol, and it named the label.
    // A label can be a different listing, so a resolved asset was quoted from the wrong
    // instrument — and, unlike the dated lookups, this one is invisible in the series
    // because the backfill then writes that price under the label.
    //
    // A close stored for today would make the dated window fresh and the backfill would
    // never run, so the provider has to answer the latest quote here: the mock serves a
    // chart with a close and no timestamps, which `get_price` reads and
    // `get_historical_prices` rejects as no data. Nothing is seeded for this asset at all,
    // deliberately: a seeded close for today would be what the backfill read instead of the
    // quote, and the assertion would pass without the resolved symbol ever being asked for.
    let (pool, user) = db_with_user("the_current_price_backfill_asks_the_provider_for_the_resolved_symbol").await;
    let buy_day = NaiveDate::from_ymd_opt(2024, 1, 2).unwrap();

    let port_id = seed_portfolio(&pool, user, "Current quote", "USD").await;
    let asset_id = seed_asset(&pool, port_id, "RES", "Priced by its provider symbol").await;
    seed_transaction_at(&pool, asset_id, "BUY", 10.0, 100.0, 0.0, "2024-01-02T00:00:00Z").await;
    sqlx::query(
        "INSERT INTO asset_pricing_identity (asset_id, provider, provider_symbol, source) \
         VALUES ($1, 'openfigi', 'RES.DE', 'isin+venue')",
    )
    .bind(asset_id)
    .execute(&pool)
    .await
    .unwrap();

    let yahoo = MockYahoo::serving([("RES.DE", LATEST_QUOTE_ONLY)]);
    let client = Client::tracked(build_rocket_pricing(pool, user, yahoo.base_url())).await.unwrap();
    let series = weekly_series(&client, port_id).await;

    let mut priced_weeks = 0;
    for (date, value) in &series {
        if *date < buy_day {
            continue;
        }
        assert_eq!(
            *value,
            "425.00".parse::<Decimal>().unwrap(),
            "the week of {date} must be priced from the resolved symbol's quote (10 x 42.50)"
        );
        priced_weeks += 1;
    }
    assert!(priced_weeks > 0, "the backfill must price the weeks from the first buy onward");
}
