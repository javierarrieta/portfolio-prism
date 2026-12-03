//! The read side of `asset_pricing_identity`: one batched query for the price path.
//!
//! `provider_symbols_for` answers "which symbol does the price provider know this asset
//! under", and it is read on every portfolio open — `build_tax_report` and
//! `compute_performance` both walk the portfolio's assets. So the properties pinned here are
//! the ones a caller depends on rather than the ones the SQL happens to have: absence means
//! *no resolution* (the caller's fallback is the label, and "resolved" has to stay
//! distinguishable from "fell back"), one call answers for the whole batch, and a request
//! with nothing to ask about never reaches the database.

mod common;

use std::time::Duration;

use backend_rust::services::identity::provider_symbols_for;
use common::{db_with_user, pool_options, seed_asset, seed_portfolio, test_pool_url};

/// The fallback lives at the call site, not here: an empty map means "ask for the label",
/// which is exactly today's behaviour for every asset imported before the resolver existed
/// and for every CSV-imported asset, which has no ISIN to resolve from. Returning the label
/// from this function would hide the distinction a gate and a reviewer both need to see.
#[tokio::test]
async fn a_portfolio_with_no_resolutions_reads_as_empty() {
    let (pool, user) = db_with_user("identity_empty").await;
    let port = seed_portfolio(&pool, user, "P", "EUR").await;
    let a = seed_asset(&pool, port, "AAA", "A").await;
    assert!(provider_symbols_for(&pool, &[a]).await.is_empty());
}

#[tokio::test]
async fn one_query_returns_every_resolution_it_was_asked_for() {
    let (pool, user) = db_with_user("identity_many").await;
    let port = seed_portfolio(&pool, user, "P", "EUR").await;
    let a = seed_asset(&pool, port, "AAA", "A").await;
    let b = seed_asset(&pool, port, "BBB", "B").await;
    sqlx::query(
        "INSERT INTO asset_pricing_identity (asset_id, provider, provider_symbol, source)
         VALUES ($1,'openfigi','AAA.DE','isin+venue'), ($2,'openfigi','BBB.AS','isin+venue')",
    )
    .bind(a)
    .bind(b)
    .execute(&pool)
    .await
    .unwrap();

    let got = provider_symbols_for(&pool, &[a, b]).await;
    assert_eq!(got.get(&a).map(String::as_str), Some("AAA.DE"));
    assert_eq!(got.get(&b).map(String::as_str), Some("BBB.AS"));
}

/// An empty request takes no connection, not merely "returns an empty map".
///
/// The plain assertion — `provider_symbols_for(&pool, &[]).await.is_empty()` — passes either
/// way, because a read that fails is also answered with an empty map. So the pool is starved
/// instead: it allows one connection, the test holds it, and production's `acquire_timeout`
/// is five seconds. A query would park on the acquisition until the timeout below fires; a
/// request that returns before touching the database cannot.
#[tokio::test]
async fn an_empty_request_issues_no_query() {
    let url = test_pool_url("identity_none").await;
    let pool = pool_options()
        .max_connections(1)
        .connect(&url)
        .await
        .expect("a pool on the test's own database");
    let _only_connection = pool.acquire().await.expect("the pool has one connection");

    let got = tokio::time::timeout(Duration::from_millis(500), provider_symbols_for(&pool, &[]))
        .await
        .expect("an empty request returns without acquiring a connection");
    assert!(got.is_empty());
}
