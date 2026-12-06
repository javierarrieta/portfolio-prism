//! The cross-user matrix: for every mounted route, user B must not be able to
//! reach user A's data — and user A must still be able to reach their own.
//!
//! Every denial case is paired with a success case for the owner. Without the
//! pair, a guard that simply broke everything would pass this file.
//!
//! Runs under `disabled` mode with two seeded users, because that mode lets a test
//! choose which identity a request runs as. The unauthenticated path is covered
//! by `auth_test.rs`.

mod common;

use common::{
    build_rocket, db_with_user, seed_asset, seed_asset_identity, seed_identity, seed_portfolio,
    seed_transaction,
};
use rocket::http::{Header, Status};
use rocket::local::asynchronous::Client;
use backend_rust::db::DbPool;

struct Users {
    a: i64,
    b: i64,
    a_portfolio: i64,
    a_asset: i64,
    a_transaction: i64,
    b_portfolio: i64,
}

async fn seed_two_users(pool: &DbPool) -> Users {
    let a = common::seed_user(pool, "user-a").await;
    let b = common::seed_user(pool, "user-b").await;
    let a_portfolio = seed_portfolio(pool, a, "A portfolio", "USD").await;
    let b_portfolio = seed_portfolio(pool, b, "B portfolio", "USD").await;
    let a_asset = seed_asset(pool, a_portfolio, "AAA", "Asset A").await;
    let a_transaction = seed_transaction(pool, a_asset, "BUY", 1.0, 100.0, 1.0).await;
    Users { a, b, a_portfolio, a_asset, a_transaction, b_portfolio }
}

/// A client whose every request runs as `as_user`.
///
/// Bound to a variable at every call site: a `LocalRequest` borrows the `Client`,
/// so chaining straight off a temporary does not compile.
async fn client_as(pool: DbPool, as_user: i64) -> Client {
    Client::tracked(build_rocket(pool, as_user)).await.expect("valid rocket")
}

fn json() -> Header<'static> {
    Header::new("Content-Type", "application/json")
}

#[tokio::test]
async fn b_cannot_read_a_s_portfolio_but_a_can() {
    let (pool, _) = db_with_user("b_cannot_read_a_s_portfolio_but_a_can").await;
    let u = seed_two_users(&pool).await;
    let path = format!("/api/portfolios/{}", u.a_portfolio);

    let b = client_as(pool.clone(), u.b).await;
    assert_eq!(b.get(&path).dispatch().await.status(), Status::NotFound);

    let a = client_as(pool.clone(), u.a).await;
    assert_eq!(a.get(&path).dispatch().await.status(), Status::Ok);
}

#[tokio::test]
async fn b_cannot_update_or_delete_a_s_portfolio_but_a_can() {
    let (pool, _) = db_with_user("b_cannot_update_or_delete_a_s_portfolio_but_a_can").await;
    let u = seed_two_users(&pool).await;
    let path = format!("/api/portfolios/{}", u.a_portfolio);
    let body = r#"{"currency":"EUR"}"#;

    let b = client_as(pool.clone(), u.b).await;
    assert_eq!(b.patch(&path).header(json()).body(body).dispatch().await.status(), Status::NotFound);
    assert_eq!(b.delete(&path).dispatch().await.status(), Status::NotFound);

    let a = client_as(pool.clone(), u.a).await;
    assert_eq!(a.patch(&path).header(json()).body(body).dispatch().await.status(), Status::Ok);
    // A's own portfolio holds an asset, so A is blocked by content, not by access.
    assert_eq!(a.delete(&path).dispatch().await.status(), Status::Conflict);
}

#[tokio::test]
async fn delete_of_a_foreign_empty_portfolio_is_404_not_409() {
    // The existence oracle the ordering inside `delete_portfolio` removes: a
    // non-owner must not be able to tell "exists and is empty" (409) from "does not
    // exist" (404).
    let (pool, _) = db_with_user("delete_of_a_foreign_empty_portfolio_is_404_not_409").await;
    let a = common::seed_user(&pool, "user-a").await;
    let b = common::seed_user(&pool, "user-b").await;
    let empty = seed_portfolio(&pool, a, "empty but A's", "USD").await;

    let client = client_as(pool, b).await;
    assert_eq!(client.delete(format!("/api/portfolios/{empty}")).dispatch().await.status(), Status::NotFound);
}

#[tokio::test]
async fn b_cannot_delete_a_s_asset_but_a_can() {
    let (pool, _) = db_with_user("b_cannot_delete_a_s_asset_but_a_can").await;
    let u = seed_two_users(&pool).await;
    // A transaction-free asset: `delete_asset` issues a bare `DELETE FROM assets`,
    // which a foreign key rejects when transactions reference the asset. That is a
    // pre-existing bug, unrelated to access control, and pinned by its own test below
    // rather than hidden inside this one.
    let clean = seed_asset(&pool, u.a_portfolio, "CLEAN", "No transactions").await;
    let path = format!("/api/assets/{clean}");

    let b = client_as(pool.clone(), u.b).await;
    assert_eq!(b.delete(&path).dispatch().await.status(), Status::NotFound);

    let a = client_as(pool.clone(), u.a).await;
    assert_eq!(a.delete(&path).dispatch().await.status(), Status::NoContent);
}

#[tokio::test]
async fn deleting_an_asset_that_has_transactions_is_refused_with_a_reason() {
    // This is where the deferred product bug used to be recorded: `delete_asset` issued a
    // bare `DELETE FROM assets`, `transactions.asset_id` is a foreign key with no
    // cascade, nothing mapped the resulting `23503`, and the handler reported 500. It is
    // closed now — the route answers 409 with the count, and names the transaction ids it
    // will take. `tests/asset_delete_test.rs` is the full matrix; this stays because the
    // refusal is worth seeing from the isolation file, where the question is what an
    // owner is allowed to do to their own asset and the answer is "not silently".
    let (pool, _) = db_with_user("deleting_an_asset_that_has_transactions_is_refused").await;
    let u = seed_two_users(&pool).await;
    let path = format!("/api/assets/{}", u.a_asset);

    let a = client_as(pool, u.a).await;
    let resp = a.delete(&path).dispatch().await;
    assert_eq!(resp.status(), Status::Conflict);
    let body: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(body["error"], "asset_not_empty");
}

#[tokio::test]
async fn b_cannot_write_into_a_s_asset_through_b_s_own_path() {
    // The cross-portfolio nested write: B owns `b_portfolio`, A owns `a_asset`
    // inside `a_portfolio`, and B addresses the asset through B's own path.
    let (pool, _) = db_with_user("b_cannot_write_into_a_s_asset_through_b_s_own_path").await;
    let u = seed_two_users(&pool).await;
    let b_path = format!("/api/portfolios/{}/assets/{}", u.b_portfolio, u.a_asset);
    let a_path = format!("/api/portfolios/{}/assets/{}", u.a_portfolio, u.a_asset);
    let body = r#"{"currency":"EUR"}"#;

    let b = client_as(pool.clone(), u.b).await;
    assert_eq!(b.patch(&b_path).header(json()).body(body).dispatch().await.status(), Status::NotFound);

    let a = client_as(pool.clone(), u.a).await;
    assert_eq!(a.patch(&a_path).header(json()).body(body).dispatch().await.status(), Status::Ok);
}

#[tokio::test]
async fn b_cannot_add_an_asset_to_a_s_portfolio() {
    let (pool, _) = db_with_user("b_cannot_add_an_asset_to_a_s_portfolio").await;
    let u = seed_two_users(&pool).await;
    let path = format!("/api/portfolios/{}/assets", u.a_portfolio);
    let body = r#"{"symbol":"ZZZ","name":"Z","asset_type":"STOCK","sector":"","currency":"USD","isin":""}"#;

    let b = client_as(pool.clone(), u.b).await;
    assert_eq!(b.post(&path).header(json()).body(body).dispatch().await.status(), Status::NotFound);

    let a = client_as(pool.clone(), u.a).await;
    // 200, not the 201 the handler's own `#[utoipa::path]` documents — a
    // pre-existing mismatch between the annotation and the return type.
    assert_eq!(a.post(&path).header(json()).body(body).dispatch().await.status(), Status::Ok);
}

#[tokio::test]
async fn b_cannot_write_a_transaction_into_a_s_asset() {
    let (pool, _) = db_with_user("b_cannot_write_a_transaction_into_a_s_asset").await;
    let u = seed_two_users(&pool).await;
    let body = r#"{"quantity": "1","price": "10","fee": "0","date":"2024-01-01T00:00:00Z","type":"BUY"}"#;
    let b_path = format!("/api/portfolios/{}/assets/{}/transactions", u.b_portfolio, u.a_asset);
    let a_path = format!("/api/portfolios/{}/assets/{}/transactions", u.a_portfolio, u.a_asset);

    let b = client_as(pool.clone(), u.b).await;
    assert_eq!(b.post(&b_path).header(json()).body(body).dispatch().await.status(), Status::NotFound);

    let a = client_as(pool.clone(), u.a).await;
    assert_eq!(a.post(&a_path).header(json()).body(body).dispatch().await.status(), Status::Ok);
}

#[tokio::test]
async fn b_cannot_list_or_delete_a_s_transactions() {
    let (pool, _) = db_with_user("b_cannot_list_or_delete_a_s_transactions").await;
    let u = seed_two_users(&pool).await;
    let list = format!("/api/portfolios/{}/transactions", u.a_portfolio);
    let del = format!("/api/transactions/{}", u.a_transaction);

    let b = client_as(pool.clone(), u.b).await;
    assert_eq!(b.get(&list).dispatch().await.status(), Status::NotFound);
    assert_eq!(b.delete(&del).dispatch().await.status(), Status::NotFound);

    let a = client_as(pool.clone(), u.a).await;
    assert_eq!(a.get(&list).dispatch().await.status(), Status::Ok);
    assert_eq!(a.delete(&del).dispatch().await.status(), Status::NoContent);
}

#[tokio::test]
async fn b_cannot_read_a_s_tax_summary_performance_or_sell_pnl() {
    let (pool, _) = db_with_user("b_cannot_read_a_s_tax_summary_performance_or_sell_pnl").await;
    let u = seed_two_users(&pool).await;
    let q = "strategy=FIFO&threshold_days=365";
    let paths = vec![
        format!("/api/portfolios/{}/tax-summary?{q}", u.a_portfolio),
        format!("/api/portfolios/{}/performance", u.a_portfolio),
    ];

    let b = client_as(pool.clone(), u.b).await;
    for path in &paths {
        assert_eq!(b.get(path).dispatch().await.status(), Status::NotFound, "{path}");
    }

    let a = client_as(pool.clone(), u.a).await;
    for path in &paths {
        assert_eq!(a.get(path).dispatch().await.status(), Status::Ok, "{path}");
    }

    // The sell-pnl route: the 15th operation, absent from the spec's inventory.
    let sell = seed_transaction(&pool, u.a_asset, "SELL", 1.0, 120.0, 1.0).await;
    let pnl = format!("/api/transactions/{sell}/pnl?{q}");
    assert_eq!(b.get(&pnl).dispatch().await.status(), Status::NotFound);
    assert_eq!(a.get(&pnl).dispatch().await.status(), Status::Ok);

    // The dated variant, which the grep-based access gate cannot see: it is a
    // parameter-dependent path on an existing route, so this matrix is the real gate
    // (Access level, spec). `require` runs before the window is even parsed, so B's
    // dated request is a 404 and not a 422.
    let dated_b = format!("/api/portfolios/{}/tax-summary?strategy=FIFO&threshold_days=365&from=2024-01-01&to=2024-12-31", u.a_portfolio);
    assert_eq!(b.get(&dated_b).dispatch().await.status(), Status::NotFound);

    // A's own dated request gets past the access check and stops at the window: the
    // fixture has one transaction and no seeded close, so a window that could be answered
    // would reach the provider. `from > to` proves the request arrived instead.
    let invalid_a = format!("/api/portfolios/{}/tax-summary?from=2024-12-31&to=2024-01-01", u.a_portfolio);
    assert_eq!(a.get(&invalid_a).dispatch().await.status(), Status::UnprocessableEntity);
}

#[tokio::test]
async fn the_list_endpoint_returns_no_foreign_rows() {
    // D-5: filtering only the portfolios query would still return B's asset rows,
    // because the assets query had no filter at all and the handler groups by
    // portfolio_id afterwards.
    let (pool, _) = db_with_user("the_list_endpoint_returns_no_foreign_rows").await;
    let u = seed_two_users(&pool).await;
    seed_asset(&pool, u.b_portfolio, "BBB", "Asset B").await;

    let a = client_as(pool, u.a).await;
    let resp = a.get("/api/portfolios/").dispatch().await;
    assert_eq!(resp.status(), Status::Ok);
    let body: serde_json::Value = resp.into_json().await.unwrap();
    let portfolios = body.as_array().unwrap();
    assert_eq!(portfolios.len(), 1, "A must see exactly their own portfolio");
    let serialised = serde_json::to_string(&portfolios).unwrap();
    assert!(serialised.contains("AAA"));
    assert!(!serialised.contains("BBB"), "A's response leaked B's asset rows");
}

#[tokio::test]
async fn a_nonexistent_portfolio_is_404_not_201_when_creating_an_asset() {
    // D-6: the insert used to accept any portfolio_id and create a dangling asset.
    let (pool, _) = db_with_user("a_nonexistent_portfolio_is_404_not_201_when_creating_an_asset").await;
    let a = common::seed_user(&pool, "user-a").await;
    let client = client_as(pool, a).await;
    let resp = client
        .post("/api/portfolios/4242/assets")
        .header(json())
        .body(r#"{"symbol":"ZZZ","name":"Z","asset_type":"STOCK","sector":"","currency":"USD","isin":""}"#)
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::NotFound);
}

#[tokio::test]
async fn two_users_sharing_an_email_cannot_reach_each_other_s_rows() {
    // What makes "email never decides ownership" enforceable rather than a comment:
    // with self-registration enabled, an email claim is claimable by anyone.
    let (pool, _) = db_with_user("two_users_sharing_an_email_cannot_reach_each_other_s_rows").await;
    let a = common::seed_user(&pool, "user-a").await;
    let b = common::seed_user(&pool, "user-b").await;
    for id in [a, b] {
        sqlx::query("UPDATE users SET email = 'shared@example.com' WHERE id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
    }
    let a_portfolio = seed_portfolio(&pool, a, "A's", "USD").await;

    let client = client_as(pool, b).await;
    let resp = client.get(format!("/api/portfolios/{a_portfolio}")).dispatch().await;
    assert_eq!(resp.status(), Status::NotFound, "a shared email must grant nothing");
}

// Routes with no id to attack.
//
// `POST /api/portfolios/` and `GET /api/assets/lookup` authenticate but check no
// resource id, so there is no cross-user case to invent here. The first is covered
// by the ownership it asserts (every other test depends on that column) and by the
// F1 sweep in `auth_test.rs`; the second touches none of the three tables.

// ---------------------------------------------------------------------------
// Identity resolution.
//
// `POST /api/assets/resolve-identity` is the third route with no id to attack, and the one
// of the three that does read a table. §4.2 of the import-identity spec scoped its lookup to
// "an asset in the caller's portfolio"; the implementation reads `asset_pricing_identity`
// globally instead, on the reasoning that an `(isin, exchange)` pair names an instrument and
// not a holding, so a second tenant importing the same fund should not pay the provider for
// the answer the first tenant already bought. That is a deliberate disclosure, and this is
// the case that keeps it a bounded one: the shared answer is the instrument, and nothing else
// crosses.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn b_resolving_a_s_isin_and_venue_receives_nothing_of_a_s_rows() {
    // Spec §8's one case for the new route.
    let (pool, _) = db_with_user("b_resolving_a_s_isin_and_venue_receives_nothing").await;
    let u = seed_two_users(&pool).await;
    // A's holding, with a symbol and a name distinctive enough that either one appearing in
    // B's response is visible rather than hidden behind a generic label.
    let a_asset = seed_asset_identity(
        &pool,
        u.a_portfolio,
        "ACMEWORLD",
        "Acme All-World Fund",
        Some("IE00BK5BQT80"),
        Some("XETR"),
    )
    .await;
    seed_identity(&pool, a_asset, "openfigi", "VWCE.DE", "human").await;
    // A second identity row, so a response that counted the rows the join matched would say
    // 2 here and cannot be confused with the caller's own batch of one.
    let a_bond = seed_asset_identity(
        &pool,
        u.a_portfolio,
        "ACMEBOND",
        "Acme Aggregate Bond",
        Some("IE00B3LQBW43"),
        Some("XETR"),
    )
    .await;
    seed_identity(&pool, a_bond, "openfigi", "AGGH.DE", "human").await;

    let b = client_as(pool, u.b).await;
    let res = b
        .post("/api/assets/resolve-identity")
        .header(json())
        .body(r#"{"items":[{"client_ref":"row-1","isin":"IE00BK5BQT80","exchange":"XETR"}]}"#)
        .dispatch()
        .await;
    assert_eq!(res.status(), Status::Ok);
    let body: serde_json::Value = res.into_json().await.unwrap();

    // What B *is* meant to receive: A's `provider_symbol`, labelled `rule: "human"`. That is
    // the shared answer, not the leak — the pair names the same fund in both portfolios, and
    // B's own write path stores B's own identity row from it. `build_rocket`'s resolver
    // answers `provider_down`, so a resolved row here can only have come off the table: this
    // is the §4.2 read being exercised, not described.
    let item = &body["items"][0];
    assert_eq!(item["kind"], "resolved");
    assert_eq!(item["provider_symbol"], "VWCE.DE");
    assert_eq!(item["rule"], "human");

    // And nothing else. The key sets are the assertion that cannot rot: a future field
    // carrying an asset id, a portfolio id or a count of matched rows fails here, where a
    // substring search on the body would be satisfied by whatever name it was given. The
    // ids themselves are pinned this way rather than by `!body.contains("4")`, which could
    // never hold — `client_ref: "row-1"` and `resolved: 1` are numbers too.
    let mut item_keys: Vec<&str> = item.as_object().unwrap().keys().map(String::as_str).collect();
    item_keys.sort();
    assert_eq!(
        item_keys,
        [
            "candidates",
            "client_ref",
            "kind",
            "name",
            "provider_symbol",
            "retry_after_seconds",
            "rule",
            "security_type",
            "ticker",
        ],
        "the answer carries the instrument and nothing about whose row it came from: {body}"
    );
    let mut body_keys: Vec<&str> = body.as_object().unwrap().keys().map(String::as_str).collect();
    body_keys.sort();
    assert_eq!(body_keys, ["items", "provider_status", "resolved", "unverified"]);

    // The two counts are the caller's batch, not the table's: one row asked, one answered,
    // although A holds two identity rows.
    assert_eq!(body["resolved"], 1);
    assert_eq!(body["unverified"], 0);

    // A table answer carries no label at all, which is what keeps "no user-supplied symbol or
    // name" true rather than merely unobserved: the columns exist on the row and stay null.
    assert!(item["ticker"].is_null(), "no symbol of A's: {body}");
    assert!(item["name"].is_null(), "no name of A's: {body}");
    assert!(item["security_type"].is_null());
    assert!(item["candidates"].is_array());

    // The text-level half of the same claim: none of A's own labels appear anywhere in the
    // body.
    let text = body.to_string();
    for mine in ["ACMEWORLD", "Acme All-World Fund", "ACMEBOND", "Acme Aggregate Bond", "A portfolio"] {
        assert!(!text.contains(mine), "the response leaked A's {mine}: {text}");
    }
}

// ---------------------------------------------------------------------------
// Export.
//
// The static access gate cannot see these: the ids arrive in a query string and
// the rows are reached by `WHERE portfolio_id = ?`, neither of which Rule B
// matches. This file is the gate for the export route.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn b_cannot_export_a_s_portfolio_but_a_can() {
    // The export handler loops `require(.., Viewer)` over every id before it reads
    // anything. This is what proves that loop exists; the static gate cannot.
    let (pool, _) = db_with_user("b_cannot_export_a_s_portfolio_but_a_can").await;
    let u = seed_two_users(&pool).await;
    let path = format!("/api/backup/export?portfolio_ids={}", u.a_portfolio);

    let b = client_as(pool.clone(), u.b).await;
    assert_eq!(b.get(&path).dispatch().await.status(), Status::NotFound);

    let a = client_as(pool.clone(), u.a).await;
    assert_eq!(a.get(&path).dispatch().await.status(), Status::Ok);
}

#[tokio::test]
async fn one_foreign_id_denies_the_whole_export() {
    // A request for `[mine, theirs]` must not return mine and quietly drop theirs.
    // A partial success would look like a bug in the user's own selection.
    let (pool, _) = db_with_user("one_foreign_id_denies_the_whole_export").await;
    let u = seed_two_users(&pool).await;
    let path = format!("/api/backup/export?portfolio_ids={},{}", u.a_portfolio, u.b_portfolio);

    let a = client_as(pool, u.a).await;
    let res = a.get(&path).dispatch().await;
    assert_eq!(res.status(), Status::NotFound);
    // And the denial carries no rows at all: a partial bundle would be the leak.
    let body = res.into_string().await.unwrap();
    assert!(!body.contains("A portfolio"), "a denied export must not return any rows: {body}");
}

#[tokio::test]
async fn an_export_never_contains_another_user_s_rows() {
    // Positive-side proof: A's bundle of A's portfolio holds A's asset and none of
    // B's. `seed_two_users` gives B an empty portfolio, so B's asset is seeded
    // here — and A's own asset is asserted present, or an empty bundle would pass
    // the negative half for the wrong reason.
    let (pool, _) = db_with_user("an_export_never_contains_another_user_s_rows").await;
    let u = seed_two_users(&pool).await;
    seed_asset(&pool, u.b_portfolio, "BBB", "Asset B").await;

    let a = client_as(pool, u.a).await;
    let res = a
        .get(format!("/api/backup/export?portfolio_ids={}", u.a_portfolio))
        .dispatch()
        .await;
    let body: serde_json::Value = res.into_json().await.unwrap();
    let text = body.to_string();
    assert!(text.contains("Asset A"), "A's own bundle must contain A's asset: {text}");
    assert!(!text.contains("Asset B"), "A's bundle must not contain B's asset: {text}");
}

#[tokio::test]
async fn b_cannot_reach_a_s_asset_prices_but_a_can() {
    // `asset_prices` is the row `historical_prices` could not own: it hangs off an asset,
    // and the asset hangs off a portfolio, so a close is transitively owned. The static
    // gate cannot see this — `check_access_gate.sh` inspects `src/api_routes`, and no
    // route names a price table — so this test is the gate that can.
    //
    // Both users hold the *same* label on purpose: a reader that keyed the price list by
    // symbol rather than by asset would hand B the close A's asset holds, which is
    // precisely the leak the split removed.
    let (pool, _) = db_with_user("b_cannot_reach_a_s_asset_prices_but_a_can").await;
    let u = seed_two_users(&pool).await;
    let b_asset = seed_asset(&pool, u.b_portfolio, "AAA", "Asset B").await;
    let day = chrono::NaiveDate::from_ymd_opt(2024, 1, 1).expect("a real date");
    common::seed_price(&pool, u.a_asset, day, "111.11").await;
    common::seed_price(&pool, b_asset, day, "222.22").await;

    let b = client_as(pool.clone(), u.b).await;
    let res = b
        .get(format!(
            "/api/backup/export?portfolio_ids={}&include_prices=1",
            u.b_portfolio
        ))
        .dispatch()
        .await;
    assert_eq!(res.status(), Status::Ok);
    let body: serde_json::Value = res.into_json().await.unwrap();
    assert_eq!(
        body["prices"],
        serde_json::json!([{ "symbol": "AAA", "date": "2024-01-01", "close_price": "222.22" }]),
        "B's bundle must carry B's close and nothing of A's: {body}"
    );

    // The owner's half: A's own close is still readable, so the denial above is not an
    // export that reads no prices at all.
    let a = client_as(pool.clone(), u.a).await;
    let res = a
        .get(format!(
            "/api/backup/export?portfolio_ids={}&include_prices=1",
            u.a_portfolio
        ))
        .dispatch()
        .await;
    assert_eq!(res.status(), Status::Ok);
    let body: serde_json::Value = res.into_json().await.unwrap();
    assert_eq!(
        body["prices"],
        serde_json::json!([{ "symbol": "AAA", "date": "2024-01-01", "close_price": "111.11" }]),
        "A must still read their own close: {body}"
    );
}

// ---------------------------------------------------------------------------
// Restore.
//
// The restore routes resolve no caller-supplied id — every row they write takes its
// owner from the session — so the cross-tenant question here is not export's "can B
// read A's rows". It is the other direction: a bundle is data that arrived from
// another user, and carrying it across a tenant boundary must neither hand A's rows
// to B nor let B write into A's space.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_bundle_exported_by_a_and_restored_by_b_becomes_b_s() {
    // Restore always writes the caller as owner. A bundle is data, not a grant:
    // carrying A's rows into B's session must not make them visible to A, and must
    // not let B write into A's space.
    let (pool, _) = db_with_user("a_bundle_exported_by_a_and_restored_by_b_becomes_b_s").await;
    let u = seed_two_users(&pool).await;
    let exported: String = {
        let a = client_as(pool.clone(), u.a).await;
        a.get(format!("/api/backup/export?portfolio_ids={}", u.a_portfolio))
            .dispatch()
            .await
            .into_string()
            .await
            .unwrap()
    };

    let b = client_as(pool.clone(), u.b).await;
    let res = b
        .post("/api/backup/restore?mode=copy")
        .header(json())
        .body(exported)
        .dispatch()
        .await;
    assert_eq!(res.status(), Status::Ok);
    let body: serde_json::Value = res.into_json().await.unwrap();
    let new_id = body["portfolio_ids"][0].as_i64().unwrap();
    // Deliberately not `assert_ne!(new_id, u.a_portfolio)`: `portfolios.id` is
    // `BIGINT GENERATED ALWAYS AS IDENTITY` and A's portfolio is the first row the
    // fixture writes, so that comparison could never fail. The claim underneath it
    // can fail, and is what "a restore allocates its own ids" is for: the restore
    // wrote new rows in B's space and left every one of A's rows where it was.
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM portfolios WHERE owner_id = $1), \
                (SELECT COUNT(*) FROM portfolios WHERE owner_id = $2)",
    )
    .bind(u.b)
    .bind(u.a)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        counts, (2, 1),
        "B gained exactly the restored portfolio and A lost none of their own"
    );

    let owner: (Option<i64>,) = sqlx::query_as("SELECT owner_id FROM portfolios WHERE id = $1")
        .bind(new_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(owner.0, Some(u.b), "the restorer owns what they restored");

    // And A cannot see it.
    let a = client_as(pool.clone(), u.a).await;
    assert_eq!(
        a.get(format!("/api/portfolios/{new_id}")).dispatch().await.status(),
        Status::NotFound
    );
}
