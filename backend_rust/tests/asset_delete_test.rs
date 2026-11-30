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
async fn a_named_set_that_is_not_the_asset_s_set_refuses_rather_than_guessing() {
    // The named set is a subset here: the human saw one transaction, the asset has two.
    // A boolean would have destroyed the one nobody looked at.
    //
    // Named as a subset, not as a race, because that is all this can prove from one
    // thread: the real race — a row committed *between* the route's read and its delete
    // — needs a write injected mid-handler, and there is no seam to inject one through.
    // What closes that window is the `FOR UPDATE` on the asset row, and what makes its
    // absence survivable is the `23503` mapping on the asset delete. Neither is provable
    // from a local client; both are stated in the handler rather than pretended here.
    let (pool, user) = db_with_user("asset_delete_stale_set").await;
    let pid = seed_portfolio(&pool, user, "Del", "USD").await;
    let asset = seed_asset(&pool, pid, "VTI", "Vanguard").await;
    let t1 = seed_transaction(&pool, asset, "BUY", 1.0, 100.0, 0.0).await;
    let t2 = seed_transaction(&pool, asset, "SELL", 1.0, 110.0, 0.0).await;
    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();

    let resp = client
        .delete(format!("/api/assets/{asset}"))
        .header(ContentType::JSON)
        .body(json!({"transaction_ids": [t1]}).to_string())
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Conflict);
    let body: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(body["error"], "asset_changed");
    assert_eq!(body["transactions"], 2, "the refusal names what is actually there");
    // Both rows survive, including `t2` — the one nobody named, and the whole point.
    assert_eq!(counts(&pool).await, (1, 2, 0), "a refusal deletes nothing");
    assert_eq!(
        sqlx::query_scalar!("SELECT COUNT(*) FROM transactions WHERE id = $1", t2)
            .fetch_one(&pool)
            .await
            .unwrap(),
        Some(1),
        "the row nobody named has to survive the refusal"
    );
}

#[tokio::test]
async fn naming_the_same_id_twice_is_the_same_set() {
    // The set is a set. A caller that sent `[t1, t1]` did not authorize two rows, and
    // refusing it would be a refusal the caller cannot fix: the ids they were given are
    // the ids they sent.
    let (pool, user) = db_with_user("asset_delete_duplicate_ids").await;
    let pid = seed_portfolio(&pool, user, "Del", "USD").await;
    let asset = seed_asset(&pool, pid, "VTI", "Vanguard").await;
    let t1 = seed_transaction(&pool, asset, "BUY", 1.0, 100.0, 0.0).await;
    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();

    let resp = client
        .delete(format!("/api/assets/{asset}"))
        .header(ContentType::JSON)
        .body(json!({"transaction_ids": [t1, t1, t1]}).to_string())
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::NoContent);
    assert_eq!(counts(&pool).await, (0, 0, 0));
}

#[tokio::test]
async fn an_asset_that_is_not_there_is_a_404_not_a_question() {
    // A missing asset must not read as a question. A caller retrying a delete for an
    // asset someone else already removed would otherwise be told `asset_not_empty` —
    // "go ahead and delete it" — about a thing that is gone.
    let (pool, user) = db_with_user("asset_delete_missing_asset").await;
    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();

    let resp = client.delete("/api/assets/999999").dispatch().await;
    assert_eq!(resp.status(), Status::NotFound);
    let body: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(body["error"], "not_found");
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
async fn a_body_that_did_not_parse_is_refused_not_read_as_a_probe() {
    // Rocket's `Option<Json<_>>` would have turned this into `None`, which on this route
    // means "the question" — so a caller with a typo in its body got `409
    // asset_not_empty`, a response that reads as "now you may proceed". `DeleteBody`
    // keeps the safe half (nothing is deleted) and drops the misleading half.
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
    assert_eq!(resp.status(), Status::BadRequest);
    assert_eq!(
        resp.into_json::<serde_json::Value>().await.unwrap()["error"],
        "malformed_body"
    );
    assert_eq!(counts(&pool).await, (1, 1, 0));
}

#[tokio::test]
async fn a_body_missing_the_field_is_refused_too() {
    // `{}` is not "no transactions named" — that is `{"transaction_ids":[]}`, and that
    // one is a set the server can compare. A body missing the field is a body the caller
    // did not finish writing.
    let (pool, user) = db_with_user("asset_delete_missing_field").await;
    let pid = seed_portfolio(&pool, user, "Del", "USD").await;
    let asset = seed_asset(&pool, pid, "VTI", "Vanguard").await;
    seed_transaction(&pool, asset, "BUY", 1.0, 100.0, 0.0).await;
    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();

    let resp = client
        .delete(format!("/api/assets/{asset}"))
        .header(ContentType::JSON)
        .body("{}")
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::BadRequest);
    assert_eq!(
        resp.into_json::<serde_json::Value>().await.unwrap()["error"],
        "malformed_body"
    );
    assert_eq!(counts(&pool).await, (1, 1, 0));
}
