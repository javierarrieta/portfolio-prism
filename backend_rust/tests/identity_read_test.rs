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
    // A third resolution the request does not name, in a portfolio it does not name either.
    // In production the argument is one portfolio's ids, and an unscoped read would put
    // another portfolio's symbols in this map — a price series nobody asked for, and one the
    // caller would then apply to an asset that is not in the report. Without this row, a
    // query missing its `WHERE` answers exactly `{a, b}` and the test above passes.
    let other = seed_portfolio(&pool, user, "Other", "EUR").await;
    let c = seed_asset(&pool, other, "CCC", "C").await;
    sqlx::query(
        "INSERT INTO asset_pricing_identity (asset_id, provider, provider_symbol, source)
         VALUES ($1,'openfigi','AAA.DE','isin+venue'), ($2,'openfigi','BBB.AS','isin+venue'),
                ($3,'openfigi','CCC.TO','isin+venue')",
    )
    .bind(a)
    .bind(b)
    .bind(c)
    .execute(&pool)
    .await
    .unwrap();

    let got = provider_symbols_for(&pool, &[a, b]).await;
    assert_eq!(got.get(&a).map(String::as_str), Some("AAA.DE"));
    assert_eq!(got.get(&b).map(String::as_str), Some("BBB.AS"));
    assert_eq!(got.len(), 2, "only the ids asked for may be in the answer");
    assert_eq!(
        got.get(&c),
        None,
        "`CCC.TO` belongs to a portfolio nobody asked about"
    );
}

/// The degrade path: a read that fails is a missing cache, not a failed report.
///
/// `a_portfolio_with_no_resolutions_reads_as_empty` cannot pin this. Its read
/// *succeeds* and returns zero rows, so an implementation that `expect`ed on the error —
/// turning a transient database failure into a panic that fails `build_tax_report` — would
/// leave it green. Here the table is renamed away first, so the query really does fail, and
/// the contract is that the caller still gets an empty map (and so still falls back to the
/// label). Asserting anything at all also means the call did not panic.
#[tokio::test]
async fn a_failed_read_degrades_to_an_empty_map() {
    let (pool, user) = db_with_user("identity_read_fails").await;
    let port = seed_portfolio(&pool, user, "P", "EUR").await;
    let a = seed_asset(&pool, port, "AAA", "A").await;
    sqlx::query("ALTER TABLE asset_pricing_identity RENAME TO asset_pricing_identity_gone")
        .execute(&pool)
        .await
        .expect("the test owns this database, so it can break the table");

    let got = provider_symbols_for(&pool, &[a]).await;
    assert!(
        got.is_empty(),
        "a failed read is a cache miss, not an error: {got:?}"
    );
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
