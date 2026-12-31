//! Pricing tests that must not reach the internet, and that mean an **outage**: the
//! provider could not answer, as opposed to answering that it has no such symbol.
//!
//! Three of these lived in `src/engines/stats_engine.rs` as unit tests and reached
//! `query1.finance.yahoo.com` on every run. They asked for symbols Yahoo does not
//! know and treated the resulting 404 as "the provider has no data"; one of them,
//! `a_provider_outage_prices_from_the_stored_window_instead_of_zero`, proved a
//! provider outage with a real outbound request. They were integration tests by
//! behaviour — a database and a provider — so they live here now, beside the mock.
//!
//! The outage is [`MockYahoo::unavailable`] — a local 503 — and deliberately not the
//! plain 404 that [`MockYahoo::start`] answers with. Since `classify_chart_failure` the
//! two are different answers: the 404 envelope is `NoData` (a 422 naming the symbol), the
//! 503 is `ProviderUnavailable` (a retryable 503). An outage test that took the 404
//! default would keep its name and prove something else — which is what this file did
//! until the mock could answer 5xx.
//!
//! Bodies are verbatim from the unit tests. Only the service construction changed,
//! from `CurrencyService::new()` to one pointed at [`MockYahoo`].

mod common;

use backend_rust::engines::stats_engine::StatsEngine;
use backend_rust::models::{Asset, Transaction};
use backend_rust::services::currency_service::{
    CurrencyService, PricingError, PRICE_WINDOW_FRESH_DAYS,
};
use chrono::{DateTime, Utc};
use common::MockYahoo;
use rust_decimal::Decimal;
use backend_rust::db::DbPool;
use std::str::FromStr;

/// A migrated database with empty price tables — what each moved test assumed when it was
/// a unit test. The caller name keeps each test on its own database, so a close written by
/// one cannot answer another's outage.
async fn empty_price_table(caller: &str) -> DbPool {
    common::test_pool(caller).await
}

/// A real portfolio holding one real asset, so a close the code caches has an
/// `asset_prices.asset_id` to name and a seeded one has a row to belong to. A fabricated
/// `Asset { id: 1, .. }` still prices from the provider, but the cache write under it fails
/// its foreign key silently (`cache_price` ignores the error), which is not a state a
/// fixture should sit in.
async fn seed_asset(pool: &DbPool, symbol: &str) -> Asset {
    let portfolio_id: i64 = sqlx::query_scalar(
        "INSERT INTO portfolios (name, currency, base_currency) VALUES ($1, 'USD', 'USD') RETURNING id",
    )
    .bind(symbol)
    .fetch_one(pool)
    .await
    .unwrap();
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO assets (portfolio_id, symbol, name, asset_type, currency) \
         VALUES ($1, $2, $2, 'STOCK', 'USD') RETURNING id",
    )
    .bind(portfolio_id)
    .bind(symbol)
    .fetch_one(pool)
    .await
    .unwrap();

    Asset {
        id,
        portfolio_id,
        symbol: symbol.to_string(),
        name: symbol.to_string(),
        asset_type: "STOCK".to_string(),
        sector: None,
        currency: "USD".to_string(),
        isin: None,
        exchange: None,
    }
}

/// One close, in Yahoo's chart envelope. The service takes the last non-null entry
/// of `indicators.quote[0].close`.
const MOCKED_CHART: &str = r#"{"chart":{"result":[{"timestamp":[],"indicators":{"quote":[{"close":[42.50]}]}}],"error":null}}"#;

#[tokio::test]
async fn a_mocked_close_prices_the_portfolio_so_the_success_path_is_hermetic_too() {
    // The 404 direction proves the seam fails honestly. This proves it succeeds
    // honestly: a close served locally has to survive URL construction, the
    // request, and response parsing to land in the portfolio value. That is the
    // half of the pricing path the outage tests do not cover, and the half
    // v0.0.6-M5's release notes had to describe as untested.
    let pool = empty_price_table("mocked_close_prices_portfolio").await;
    let yahoo = MockYahoo::serving([("MOCKED", MOCKED_CHART)]);
    let svc = CurrencyService::with_base_url(yahoo.base_url());

    let asset = seed_asset(&pool, "MOCKED").await;
    let buy = Transaction {
        id: 1,
        asset_id: asset.id,
        r#type: "BUY".to_string(),
        quantity: "10.0".to_string(),
        price: "100.0".to_string(),
        fee: "0.0".to_string(),
        date: DateTime::parse_from_rfc3339("2024-06-01T00:00:00Z").unwrap().with_timezone(&Utc),
        provenance_portfolio_id: 1,
        provenance_portfolio_name: "Origin".to_string(),
    };

    let result = StatsEngine::calculate_portfolio_performance(&pool, &[asset], &[buy], "USD", &svc)
        .await
        .unwrap();
    let value = result.get("metrics").unwrap().get("portfolio_value").unwrap()
        .as_str().unwrap();

    assert_eq!(
        Decimal::from_str(value).unwrap(),
        Decimal::from_str("425.00").unwrap(),
        "10 shares at the served close of 42.50; anything else means the mock was bypassed"
    );
    assert!(
        yahoo.paths().iter().any(|p| p.contains("/v8/finance/chart/MOCKED")),
        "the request must actually have been made, not short-circuited"
    );
}

#[tokio::test]
async fn test_multicurrency_asset_with_conversion() {
    let pool = empty_price_table("multicurrency_asset_with_conversion").await;
    let yahoo = MockYahoo::unavailable();
    let svc = CurrencyService::with_base_url(yahoo.base_url());

    let asset = Asset {
        id: 1,
        portfolio_id: 1,
        symbol: "NESF".to_string(),
        name: "Nestle".to_string(),
        asset_type: "STOCK".to_string(),
        sector: None,
        currency: "CHF".to_string(),
        isin: None,
        exchange: None,
    };
    let tx = Transaction {
        id: 1,
        asset_id: 1,
        r#type: "BUY".to_string(),
        quantity: "10.0".to_string(),
        price: "100.0".to_string(),
        fee: "0.0".to_string(),
        date: DateTime::parse_from_rfc3339("2024-06-01T00:00:00Z").unwrap().with_timezone(&Utc),
        provenance_portfolio_id: 1,
        provenance_portfolio_name: "Origin".to_string(),
    };

    let result = StatsEngine::calculate_portfolio_performance(
        &pool,
        &[asset],
        &[tx],
        "USD",
        &svc,
    ).await.unwrap();

    let metrics = result.get("metrics").unwrap();
    let value = metrics.get("portfolio_value").unwrap().as_str().unwrap();
    assert_eq!(value, "0");
}
#[tokio::test]
async fn test_fallback_to_current_price_when_no_historical_data() {
    let pool = empty_price_table("fallback_to_current_price").await;
    let yahoo = MockYahoo::unavailable();
    let svc = CurrencyService::with_base_url(yahoo.base_url());

    let asset = Asset {
        id: 1,
        portfolio_id: 1,
        symbol: "TESTFALLBACK".to_string(),
        name: "Test Fallback".to_string(),
        asset_type: "STOCK".to_string(),
        sector: None,
        currency: "USD".to_string(),
        isin: None,
        exchange: None,
    };
    let tx = Transaction {
        id: 1,
        asset_id: 1,
        r#type: "BUY".to_string(),
        quantity: "10.0".to_string(),
        price: "50.0".to_string(),
        fee: "0.0".to_string(),
        date: DateTime::parse_from_rfc3339("2024-06-01T00:00:00Z").unwrap().with_timezone(&Utc),
        provenance_portfolio_id: 1,
        provenance_portfolio_name: "Origin".to_string(),
    };

    let result = StatsEngine::calculate_portfolio_performance(
        &pool,
        &[asset],
        &[tx],
        "USD",
        &svc,
    ).await.unwrap();

    let metrics = result.get("metrics").unwrap();
    let value = metrics.get("portfolio_value").unwrap().as_str().unwrap();
    assert_eq!(value, "0");
}
#[tokio::test]
async fn a_provider_outage_prices_from_the_stored_window_instead_of_zero() {
    // I3. `get_historical_prices` now returns `Err` where it used to hand back the
    // database rows, and an outage must not price the portfolio at zero: the
    // pre-branch code served the stale rows, and the honest error has to be
    // handled here, in the consumer, rather than by making the return type lie
    // again.
    //
    // The stored window stops one day past the freshness bound, so the provider is
    // asked for the tail, and the provider answers 503. What the fix has to produce
    // is the stored closes in the series instead of nothing at all.
    let pool = empty_price_table("provider_outage_stored_window").await;

    let today = Utc::now().date_naive();
    let symbol = "NOSUCHSYMBOL-OUTAGE";
    let asset = seed_asset(&pool, symbol).await;
    let newest = today
        - chrono::Duration::days(PRICE_WINDOW_FRESH_DAYS + 1);
    let mut date = newest - chrono::Duration::days(4);
    while date <= newest {
        sqlx::query("INSERT INTO asset_prices (asset_id, date, close_price) VALUES ($1, $2, $3)")
            .bind(asset.id)
            .bind(date)
            .bind("3.00")
            .execute(&pool)
            .await
            .unwrap();
        date = date.succ_opt().unwrap();
    }

    let buy = Transaction {
        id: 1,
        asset_id: asset.id,
        r#type: "BUY".to_string(),
        quantity: "100.0".to_string(),
        price: "100.0".to_string(),
        fee: "0.0".to_string(),
        date: (today - chrono::Duration::days(30)).and_hms_opt(0, 0, 0).unwrap().and_utc(),
        provenance_portfolio_id: 1,
        provenance_portfolio_name: "Origin".to_string(),
    };

    let yahoo = MockYahoo::unavailable();
    let svc = CurrencyService::with_base_url(yahoo.base_url());
    let result = StatsEngine::calculate_portfolio_performance(
        &pool,
        &[asset],
        &[buy],
        "USD",
        &svc,
    )
    .await
    .unwrap();

    // 100 shares x 3.00 = 300 on every date the stored window covers. Without the
    // fallback the window is discarded, `get_price` fails for the same reason, and
    // every point in the series is 0.
    let history = result.get("history").unwrap().as_array().unwrap();
    let values: Vec<Decimal> = history
        .iter()
        .filter_map(|entry| {
            entry.get("value").and_then(|v| v.as_str()).and_then(|s| Decimal::from_str(s).ok())
        })
        .collect();
    let stale = Decimal::from_str("300").unwrap();
    assert!(
        values.contains(&stale),
        "the stored closes must still price the series during an outage; got {values:?}"
    );
    assert_eq!(
        values.iter().rev().find(|v| **v > Decimal::ZERO),
        Some(&stale),
        "the last priced point must be the stored close, not zero; got {values:?}"
    );
}

#[tokio::test]
async fn a_provider_503_is_an_outage_rather_than_missing_data() {
    // The mirror of `pricing_not_found_test::a_provider_404_is_no_data_rather_than_an_outage`:
    // the same two entry points, with a provider that is down instead of one that has
    // never heard of the symbol. Pinned at the service layer because the tax report maps
    // the two to different statuses, and while the mock could answer only 404 or 200
    // there was no hermetic way to make a provider outage an answer at all.
    //
    // The asset row is seeded and no price is: the lookup is keyed by the asset, and the
    // answer under test is the provider's about the symbol it is asked for.
    let pool = empty_price_table("provider_503_is_an_outage").await;
    let yahoo = MockYahoo::unavailable();
    let svc = CurrencyService::with_base_url(yahoo.base_url());
    let to = Utc::now().date_naive();
    let symbol = "NOSUCHSYMBOL-503";
    let asset = seed_asset(&pool, symbol).await;

    match svc.get_price(asset.id, symbol, None, &pool).await {
        Err(PricingError::ProviderUnavailable(detail)) => assert!(
            detail.contains("503"),
            "the outage must say what the provider answered; got {detail}"
        ),
        other => panic!("a 503 must be an outage, got {other:?}"),
    }

    match svc
        .get_historical_prices(asset.id, symbol, to - chrono::Duration::days(30), to, &pool)
        .await
    {
        Err(PricingError::ProviderUnavailable(detail)) => assert!(
            detail.contains("503"),
            "the outage must say what the provider answered; got {detail}"
        ),
        other => panic!("a 503 must be an outage, got {other:?}"),
    }

    assert!(
        yahoo.paths().iter().any(|p| p.contains("/chart/NOSUCHSYMBOL-503")),
        "the outage has to come from a request, not from a short-circuit"
    );
}

#[tokio::test]
async fn a_created_asset_the_provider_does_not_know_warns_but_is_created() {
    // The write-boundary probe's `UnknownSymbol` arm: the provider answered (404 not-found
    // envelope), the asset is still created, and the warning is the only trace of the probe.
    let (pool, uid) = common::db_with_user("create_unknown_symbol_warns").await;
    let pid = common::seed_portfolio(&pool, uid, "P", "EUR").await;
    let yahoo = MockYahoo::start();
    let client = rocket::local::asynchronous::Client::tracked(common::build_rocket_pricing(
        pool.clone(),
        uid,
        yahoo.base_url(),
    ))
    .await
    .unwrap();

    let resp = client
        .post(format!("/api/portfolios/{pid}/assets"))
        .header(common::session_header())
        .json(&serde_json::json!({
            "symbol": "VWCE", "name": "Vanguard FTSE All-World", "asset_type": "ETF",
            "sector": null, "currency": "EUR", "isin": "IE00BK5BZW84", "exchange": ""
        }))
        .dispatch()
        .await;

    assert_eq!(resp.status(), rocket::http::Status::Ok);
    let body: serde_json::Value = resp.into_json().await.unwrap();
    let warnings = body["warnings"].as_array().expect("warnings is an array");
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().unwrap().contains("does not know")),
        "an unknown symbol must be reported as a warning, got {warnings:?}"
    );
}

#[tokio::test]
async fn a_created_asset_during_a_price_provider_outage_warns_only_about_identity() {
    // The write-boundary probe's `ProviderDown` arm: the price provider could not be asked
    // (503), which is a fact about the provider, not the asset — so no price warning is
    // produced and the create is never refused. The identity resolver in this tree is the
    // offline one (always `provider_down`), so the one warning present is the honest
    // "this asset is priced by its label" note, not a claim about the symbol.
    let (pool, uid) = common::db_with_user("create_outage_no_warning").await;
    let pid = common::seed_portfolio(&pool, uid, "P", "EUR").await;
    let yahoo = MockYahoo::unavailable();
    let client = rocket::local::asynchronous::Client::tracked(common::build_rocket_pricing(
        pool.clone(),
        uid,
        yahoo.base_url(),
    ))
    .await
    .unwrap();

    let resp = client
        .post(format!("/api/portfolios/{pid}/assets"))
        .header(common::session_header())
        .json(&serde_json::json!({
            "symbol": "VWCE", "name": "Vanguard FTSE All-World", "asset_type": "ETF",
            "sector": null, "currency": "EUR", "isin": "IE00BK5BZW84", "exchange": ""
        }))
        .dispatch()
        .await;

    assert_eq!(resp.status(), rocket::http::Status::Ok);
    let body: serde_json::Value = resp.into_json().await.unwrap();
    let warnings = body["warnings"].as_array().expect("warnings is an array");
    assert!(
        !warnings.iter().any(|w| w.as_str().unwrap().contains("does not know")),
        "a provider outage is not a verdict on the symbol, got {warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().unwrap().contains("could not resolve")),
        "the unresolved identity is the one fact worth saying here, got {warnings:?}"
    );
    assert!(
        yahoo.paths().iter().any(|p| p.contains("/v8/finance/chart/VWCE")),
        "the probe must actually consult the provider, not short-circuit to no warning"
    );
}
