//! Deleting an asset, and what it takes to be allowed to.
//!
//! The shape this file replaced: `delete_asset` issued a bare `DELETE FROM assets` and
//! mapped nothing to `23503`, so an asset with transactions came back as a nameless 500
//! while the UI promised "All associated transactions will be removed". That promise was
//! the bug — the schema refuses the cascade (`tests/foreign_keys_test.rs` pins that none
//! of the six foreign keys cascades), so the only honest outcomes were a refusal that
//! named the reason, or a cascade a human had actually authorized.
//!
//! The route now does both, and the authorization is a set of transaction ids rather
//! than a boolean. A flag would mean "delete whatever is here when you arrive"; the ids
//! mean the caller is answering for specific rows, so a transaction that appeared after
//! the human looked is a refusal rather than a casualty.

mod common;

use common::{build_rocket, db_with_user, seed_asset, seed_portfolio, seed_split_sync, seed_transaction};
use rocket::http::{ContentType, Status};
use rocket::local::asynchronous::Client;
use serde_json::json;

/// `(assets, transactions, split_sync)` for the whole database — whole-database counts
/// because the interesting failure is a partial delete, and a per-asset count would
/// hide rows that leaked to somewhere else.
async fn count(pool: &backend_rust::db::DbPool, sql: &str) -> i64 {
    sqlx::query_scalar::<_, i64>(sql)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn counts(pool: &backend_rust::db::DbPool) -> (i64, i64, i64) {
    (
        count(pool, "SELECT COUNT(*) FROM assets").await,
        count(pool, "SELECT COUNT(*) FROM transactions").await,
        count(pool, "SELECT COUNT(*) FROM split_sync").await,
    )
}

#[tokio::test]
async fn an_asset_with_no_transactions_deletes_on_the_probe() {
    // The pre-existing happy path, kept. `isolation_test.rs` and
    // `foreign_keys_test.rs:405` both delete transaction-free assets and expect 204;
    // this is the same claim from the route's own file.
    let (pool, user) = db_with_user("asset_delete_clean").await;
    let pid = seed_portfolio(&pool, user, "Del", "USD").await;
    let asset = seed_asset(&pool, pid, "VTI", "Vanguard").await;
    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();

    let resp = client.delete(format!("/api/assets/{asset}")).dispatch().await;
    assert_eq!(resp.status(), Status::NoContent);
    assert_eq!(counts(&pool).await, (0, 0, 0));
}

#[tokio::test]
async fn an_asset_with_transactions_is_refused_and_left_whole() {
    let (pool, user) = db_with_user("asset_delete_probe_refuses").await;
    let pid = seed_portfolio(&pool, user, "Del", "USD").await;
    let asset = seed_asset(&pool, pid, "VTI", "Vanguard").await;
    seed_transaction(&pool, asset, "BUY", 1.0, 100.0, 0.0).await;
    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();

    let resp = client.delete(format!("/api/assets/{asset}")).dispatch().await;
    assert_eq!(resp.status(), Status::Conflict);
    let body: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(body["error"], "asset_not_empty");
    assert!(
        body["detail"].as_str().unwrap().contains('1'),
        "the refusal has to name how many: {body}"
    );
    assert_eq!(counts(&pool).await, (1, 1, 0), "a refusal deletes nothing");
}

#[tokio::test]
async fn naming_the_transactions_deletes_the_asset_and_everything_under_it() {
    let (pool, user) = db_with_user("asset_delete_cascade_ok").await;
    let pid = seed_portfolio(&pool, user, "Del", "USD").await;
    let asset = seed_asset(&pool, pid, "VTI", "Vanguard").await;
    let t1 = seed_transaction(&pool, asset, "BUY", 1.0, 100.0, 0.0).await;
    let t2 = seed_transaction(&pool, asset, "SELL", 1.0, 110.0, 0.0).await;
    seed_split_sync(&pool, asset).await;
    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();

    let resp = client
        .delete(format!("/api/assets/{asset}"))
        .header(ContentType::JSON)
        .body(json!({"transaction_ids": [t1, t2]}).to_string())
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::NoContent);
    // The throttle row goes too — that was already true, and it is the ordering the
    // foreign keys require.
    assert_eq!(counts(&pool).await, (0, 0, 0));
}

#[tokio::test]
async fn a_transaction_that_belongs_to_another_asset_refuses_the_whole_request() {
    // The hazard the id list introduces: `require_asset` proves the caller owns *the
    // asset*, and says nothing about the ids in the body. Without this check the route
    // is a bulk transaction-delete for any id anyone guesses.
    let (pool, user) = db_with_user("asset_delete_foreign").await;
    let pid = seed_portfolio(&pool, user, "Del", "USD").await;
    let asset = seed_asset(&pool, pid, "VTI", "Vanguard").await;
    let other = seed_asset(&pool, pid, "BND", "Bonds").await;
    let mine = seed_transaction(&pool, asset, "BUY", 1.0, 100.0, 0.0).await;
    let theirs = seed_transaction(&pool, other, "BUY", 2.0, 50.0, 0.0).await;
    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();

    let resp = client
        .delete(format!("/api/assets/{asset}"))
        .header(ContentType::JSON)
        .body(json!({"transaction_ids": [mine, theirs]}).to_string())
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::BadRequest);
    let body: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(body["error"], "foreign_transaction");
    // Refused whole, not filtered: the caller's own row survives as well.
    assert_eq!(counts(&pool).await, (2, 2, 0));
}

#[tokio::test]
async fn a_set_that_no_longer_matches_refuses_rather_than_guessing() {
    // The race the id list exists to close. The human saw one transaction; something
    // wrote a second before the delete landed. A boolean would have destroyed both.
    let (pool, user) = db_with_user("asset_delete_stale_set").await;
    let pid = seed_portfolio(&pool, user, "Del", "USD").await;
    let asset = seed_asset(&pool, pid, "VTI", "Vanguard").await;
    let t1 = seed_transaction(&pool, asset, "BUY", 1.0, 100.0, 0.0).await;
    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();

    // The second row arrives after the client read its list.
    let t2 = seed_transaction(&pool, asset, "SELL", 1.0, 110.0, 0.0).await;
    let _ = t2;

    let resp = client
        .delete(format!("/api/assets/{asset}"))
        .header(ContentType::JSON)
        .body(json!({"transaction_ids": [t1]}).to_string())
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Conflict);
    let body: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(body["error"], "asset_changed");
    assert_eq!(counts(&pool).await, (1, 2, 0), "a refusal deletes nothing");
}

#[tokio::test]
async fn an_empty_list_on_an_asset_with_transactions_deletes_nothing() {
    // `{"transaction_ids":[]}` is not "none named, so none needed". It is a set, and the
    // set is wrong. Treating it as the no-body probe would make the destructive path
    // reachable by a client that meant to name rows and sent an empty array by mistake.
    let (pool, user) = db_with_user("asset_delete_empty_list").await;
    let pid = seed_portfolio(&pool, user, "Del", "USD").await;
    let asset = seed_asset(&pool, pid, "VTI", "Vanguard").await;
    seed_transaction(&pool, asset, "BUY", 1.0, 100.0, 0.0).await;
    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();

    let resp = client
        .delete(format!("/api/assets/{asset}"))
        .header(ContentType::JSON)
        .body(json!({"transaction_ids": []}).to_string())
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Conflict);
    let body: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(body["error"], "asset_changed");
    assert_eq!(counts(&pool).await, (1, 1, 0));
}

#[tokio::test]
async fn a_malformed_body_is_read_as_a_probe_and_deletes_nothing() {
    // `Option<Json<_>>` swallows the parse failure, so a broken body reads as the
    // question rather than a 400. Accepted deliberately — the other direction is the
    // dangerous one — and pinned so that a future refactor which "fixes" this by making
    // the body required has to notice what it is trading away.
    let (pool, user) = db_with_user("asset_delete_malformed").await;
    let pid = seed_portfolio(&pool, user, "Del", "USD").await;
    let asset = seed_asset(&pool, pid, "VTI", "Vanguard").await;
    seed_transaction(&pool, asset, "BUY", 1.0, 100.0, 0.0).await;
    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();

    let resp = client
        .delete(format!("/api/assets/{asset}"))
        .header(ContentType::JSON)
        .body("{\"transaction_ids\": \"not-a-list\"}")
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Conflict);
    assert_eq!(
        resp.into_json::<serde_json::Value>().await.unwrap()["error"],
        "asset_not_empty"
    );
    assert_eq!(counts(&pool).await, (1, 1, 0));
}
