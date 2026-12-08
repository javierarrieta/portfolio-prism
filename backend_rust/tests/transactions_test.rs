mod common;

use backend_rust::services::identity::{FakeResolver, ResolveOutcome};
use common::{build_rocket, build_rocket_with_identity, db_with_user, seed_asset, seed_portfolio, seed_transaction};
use rocket::http::Status;
use rocket::local::asynchronous::Client;
use rocket::serde::json::Json;

#[tokio::test]
async fn test_create_asset() {
    let (pool, user) = db_with_user("test_create_asset").await;
    let port_id = seed_portfolio(&pool, user, "Tx Test", "USD").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let body = Json(serde_json::json!({
        "symbol": "AAPL",
        "name": "Apple Inc",
        "asset_type": "STOCK",
        "sector": "Technology",
        "currency": "USD",
        "isin": "US0378331005"
    }));

    let resp = client.post(format!("/api/portfolios/{}/assets", port_id))
        .header(rocket::http::ContentType::JSON)
        .body(body.to_string())
        .dispatch()
        .await;

    assert_eq!(resp.status(), Status::Ok);
    let body_str = resp.into_string().await.unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body_str).unwrap();
    assert_eq!(parsed["symbol"], "AAPL");
    assert_eq!(parsed["portfolio_id"], port_id);
    assert!(parsed["id"].is_number());
    assert_eq!(parsed["name"], "Apple Inc");
    assert_eq!(parsed["asset_type"], "STOCK");
    assert_eq!(parsed["sector"], "Technology");
    assert_eq!(parsed["currency"], "USD");
    assert_eq!(parsed["isin"], "US0378331005");
    assert!(parsed["transactions"].is_array());
    assert_eq!(parsed["transactions"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn test_create_duplicate_asset_returns_400() {
    let (pool, user) = db_with_user("test_create_duplicate_asset_returns_400").await;
    let port_id = seed_portfolio(&pool, user, "Dup Test", "USD").await;
    let _asset_id = seed_asset(&pool, port_id, "AAPL", "Apple").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let body = Json(serde_json::json!({
        "symbol": "AAPL",
        "name": "Apple Inc",
        "asset_type": "STOCK",
        "sector": null,
        "currency": "USD",
        "isin": "US0378331005"
    }));

    let resp = client.post(format!("/api/portfolios/{}/assets", port_id))
        .header(rocket::http::ContentType::JSON)
        .body(body.to_string())
        .dispatch()
        .await;

    assert_eq!(resp.status(), Status::BadRequest);
}

#[tokio::test]
async fn test_create_transaction() {
    let (pool, user) = db_with_user("test_create_transaction").await;
    let port_id = seed_portfolio(&pool, user, "Create Tx", "USD").await;
    let asset_id = seed_asset(&pool, port_id, "GOOGL", "Google").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    // Money is a quoted string here, not a number. The write codec refuses JSON numbers
    // because they have already been through an `f64` by the time they become a `Decimal`,
    // and these columns are cost basis — see `tests/strict_decimal_test.rs` for the rule
    // and `db_types::strict_decimal_json` for why the response side stays lenient.
    let body = Json(serde_json::json!({
        "type": "BUY",
        "quantity": "10",
        "price": "150",
        "fee": "5",
        "date": "2024-06-15T00:00:00Z"
    }));

    let resp = client.post(format!("/api/portfolios/{}/assets/{}/transactions", port_id, asset_id))
        .header(rocket::http::ContentType::JSON)
        .body(body.to_string())
        .dispatch()
        .await;

    assert_eq!(resp.status(), Status::Ok);
    let body_str = resp.into_string().await.unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body_str).unwrap();
    assert_eq!(parsed["type"], "BUY");
    assert!(parsed["id"].is_number());
    assert_eq!(parsed["asset_id"], asset_id);
    assert_eq!(parsed["quantity"], "10");
    assert_eq!(parsed["price"], "150");
    assert_eq!(parsed["fee"], "5");
    assert!(parsed["date"].is_string());
}

#[tokio::test]
async fn test_create_split_transaction_forces_fee_to_zero() {
    let (pool, user) = db_with_user("test_create_split_transaction_forces_fee_to_zero").await;
    let port_id = seed_portfolio(&pool, user, "Split Tx", "USD").await;
    let asset_id = seed_asset(&pool, port_id, "NVDA", "Nvidia").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let body = Json(serde_json::json!({
        "type": "SPLIT",
        "quantity": "2",
        "price": "1",
        "fee": "5",
        "date": "2024-06-15T00:00:00Z"
    }));

    let resp = client.post(format!("/api/portfolios/{}/assets/{}/transactions", port_id, asset_id))
        .header(rocket::http::ContentType::JSON)
        .body(body.to_string())
        .dispatch()
        .await;

    assert_eq!(resp.status(), Status::Ok);
    let body_str = resp.into_string().await.unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body_str).unwrap();
    assert_eq!(parsed["type"], "SPLIT");
    assert_eq!(parsed["quantity"], "2");
    assert_eq!(parsed["price"], "1");
    assert_eq!(parsed["fee"], "0");
}

#[tokio::test]
async fn test_create_split_transaction_rejects_non_positive_ratio() {
    let (pool, user) = db_with_user("test_create_split_transaction_rejects_non_positive_ratio").await;
    let port_id = seed_portfolio(&pool, user, "Bad Split", "USD").await;
    let asset_id = seed_asset(&pool, port_id, "INTC", "Intel").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let body = Json(serde_json::json!({
        "type": "SPLIT",
        "quantity": "0",
        "price": "1",
        "fee": "0",
        "date": "2024-06-15T00:00:00Z"
    }));

    let resp = client.post(format!("/api/portfolios/{}/assets/{}/transactions", port_id, asset_id))
        .header(rocket::http::ContentType::JSON)
        .body(body.to_string())
        .dispatch()
        .await;

    assert_eq!(resp.status(), Status::BadRequest);
}

#[tokio::test]
async fn test_create_transaction_nonexistent_asset_returns_404() {
    let (pool, user) = db_with_user("test_create_transaction_nonexistent_asset_returns_404").await;
    let port_id = seed_portfolio(&pool, user, "404 Tx", "USD").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    // Money is a quoted string here, not a number. The write codec refuses JSON numbers
    // because they have already been through an `f64` by the time they become a `Decimal`,
    // and these columns are cost basis — see `tests/strict_decimal_test.rs` for the rule
    // and `db_types::strict_decimal_json` for why the response side stays lenient.
    let body = Json(serde_json::json!({
        "type": "BUY",
        "quantity": "10",
        "price": "150",
        "fee": "5",
        "date": "2024-06-15T00:00:00Z"
    }));

    let resp = client.post(format!("/api/portfolios/{}/assets/9999/transactions", port_id))
        .header(rocket::http::ContentType::JSON)
        .body(body.to_string())
        .dispatch()
        .await;

    assert_eq!(resp.status(), Status::NotFound);
}

#[tokio::test]
async fn test_list_portfolio_transactions() {
    let (pool, user) = db_with_user("test_list_portfolio_transactions").await;
    let port_id = seed_portfolio(&pool, user, "List Tx", "USD").await;
    let asset_id = seed_asset(&pool, port_id, "MSFT", "Microsoft").await;
    seed_transaction(&pool, asset_id, "BUY", 50.0, 300.0, 10.0).await;
    seed_transaction(&pool, asset_id, "BUY", 25.0, 320.0, 8.0).await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let resp = client.get(format!("/api/portfolios/{}/transactions", port_id)).dispatch().await;
    assert_eq!(resp.status(), Status::Ok);
    let body_str = resp.into_string().await.unwrap();
    let parsed: Vec<serde_json::Value> = serde_json::from_str(&body_str).unwrap();
    assert_eq!(parsed.len(), 2);
    // Verify sort order: most recent first (seed_transaction uses fixed date, but check fields)
    let tx0 = &parsed[0];
    let _tx1 = &parsed[1];
    assert!(tx0["id"].is_number());
    assert_eq!(tx0["asset_id"], asset_id);
    assert!(tx0["type"].is_string());
    assert_eq!(tx0["quantity"], "50.0");
    assert_eq!(tx0["price"], "300.0");
    assert_eq!(tx0["fee"], "10.0");
    assert!(tx0["date"].is_string());
}

#[tokio::test]
async fn test_delete_asset() {
    let (pool, user) = db_with_user("test_delete_asset").await;
    let port_id = seed_portfolio(&pool, user, "Del Asset", "USD").await;
    let asset_id = seed_asset(&pool, port_id, "TSLA", "Tesla").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let resp = client.delete(format!("/api/assets/{}", asset_id)).dispatch().await;
    assert_eq!(resp.status(), Status::NoContent);
}

#[tokio::test]
async fn test_delete_asset_not_found() {
    let (pool, user) = db_with_user("test_delete_asset_not_found").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let resp = client.delete("/api/assets/9999").dispatch().await;
    assert_eq!(resp.status(), Status::NotFound);
}

#[tokio::test]
async fn test_delete_transaction() {
    let (pool, user) = db_with_user("test_delete_transaction").await;
    let port_id = seed_portfolio(&pool, user, "Del Tx", "USD").await;
    let asset_id = seed_asset(&pool, port_id, "NVDA", "Nvidia").await;
    let tx_id = seed_transaction(&pool, asset_id, "BUY", 10.0, 500.0, 5.0).await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let resp = client.delete(format!("/api/transactions/{}", tx_id)).dispatch().await;
    assert_eq!(resp.status(), Status::NoContent);
}

#[tokio::test]
async fn test_delete_transaction_not_found() {
    let (pool, user) = db_with_user("test_delete_transaction_not_found").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let resp = client.delete("/api/transactions/9999").dispatch().await;
    assert_eq!(resp.status(), Status::NotFound);
}

#[tokio::test]
async fn test_update_asset_currency() {
    let (pool, user) = db_with_user("test_update_asset_currency").await;
    let port_id = seed_portfolio(&pool, user, "Update Asset Cur", "USD").await;
    let asset_id = seed_asset(&pool, port_id, "SAP", "SAP").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let body = Json(serde_json::json!({
        "currency": "EUR"
    }));

    let resp = client.patch(format!("/api/portfolios/{}/assets/{}", port_id, asset_id))
        .header(rocket::http::ContentType::JSON)
        .body(body.to_string())
        .dispatch()
        .await;

    assert_eq!(resp.status(), Status::Ok);
    let body_str = resp.into_string().await.unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body_str).unwrap();
    assert_eq!(parsed["currency"], "EUR");
    // Verify other fields still present after update
    assert_eq!(parsed["symbol"], "SAP");
    assert_eq!(parsed["name"], "SAP");
    assert_eq!(parsed["asset_type"], "STOCK");
    assert!(parsed["id"].is_number());

    // Verify the change persisted by listing transactions (which includes asset info)
    let resp = client.get(format!("/api/portfolios/{}/transactions", port_id)).dispatch().await;
    assert_eq!(resp.status(), Status::Ok);
}

#[rocket::async_test]
async fn a_venue_edit_re_resolves_and_is_stored_as_a_human_choice() {
    let (pool, uid) = db_with_user("venue-edit").await;
    let (pid, aid) = common::seed_asset_for_edit(&pool, uid, "GTQ1").await;
    let resolver = FakeResolver::new(vec![(vec!["IE00BK5BZW84"], ResolveOutcome::Resolved {
        provider_symbol: "VWCE.DE".into(), ticker: Some("VWCE".into()),
        name: Some("Vanguard".into()), security_type: Some("ETF".into()),
    })]);
    let client = rocket::local::asynchronous::Client::tracked(
        build_rocket_with_identity(pool.clone(), uid, resolver)).await.unwrap();

    let resp = client.patch(format!("/api/portfolios/{pid}/assets/{aid}"))
        .header(common::session_header())
        .json(&serde_json::json!({"currency": "EUR", "isin": "IE00BK5BZW84", "exchange": "XETR"}))
        .dispatch().await;
    assert_eq!(resp.status(), rocket::http::Status::Ok);

    let (source, provider_symbol, exchange): (String, String, Option<String>) = sqlx::query_as(
        "SELECT i.source, i.provider_symbol, a.exchange
           FROM asset_pricing_identity i JOIN assets a ON a.id = i.asset_id WHERE a.id = $1")
        .bind(aid).fetch_one(&pool).await.unwrap();
    assert_eq!(source, "human");
    assert_eq!(provider_symbol, "VWCE.DE");
    assert_eq!(exchange.as_deref(), Some("XETR"), "the venue is stored on the asset too");
}

#[rocket::async_test]
async fn a_body_that_tries_to_rename_the_symbol_is_refused_or_ignored() {
    // `symbol` stays out of the payload (spec §7). `AssetUpdate` has no such field, so serde
    // ignores it - and this test says so out loud, so adding the field breaks it.
    let (pool, uid) = db_with_user("venue-rename").await;
    let (pid, aid) = common::seed_asset_for_edit(&pool, uid, "GTQ1").await;
    let client = rocket::local::asynchronous::Client::tracked(
        build_rocket_with_identity(pool.clone(), uid, FakeResolver::always(ResolveOutcome::NoUniversalId))
    ).await.unwrap();

    let resp = client.patch(format!("/api/portfolios/{pid}/assets/{aid}"))
        .header(common::session_header())
        .json(&serde_json::json!({"currency": "EUR", "symbol": "VWCE"}))
        .dispatch().await;
    assert_eq!(resp.status(), rocket::http::Status::Ok);
    let (symbol,): (String,) = sqlx::query_as("SELECT symbol FROM assets WHERE id = $1")
        .bind(aid).fetch_one(&pool).await.unwrap();
    assert_eq!(symbol, "GTQ1", "a rename must not be possible through this route");
}

#[rocket::async_test]
async fn a_junk_venue_on_patch_is_a_400_not_a_500() {
    let (pool, uid) = db_with_user("venue-junk").await;
    let (pid, aid) = common::seed_asset_for_edit(&pool, uid, "GTQ1").await;
    let client = rocket::local::asynchronous::Client::tracked(
        build_rocket_with_identity(pool, uid, FakeResolver::always(ResolveOutcome::NoUniversalId))
    ).await.unwrap();
    let resp = client.patch(format!("/api/portfolios/{pid}/assets/{aid}"))
        .header(common::session_header())
        .json(&serde_json::json!({"currency": "EUR", "exchange": "nope"}))
        .dispatch().await;
    // `normalise_mic` upper-cases then validates; `nope` is not a MIC.
    assert_eq!(resp.status(), rocket::http::Status::BadRequest);
}

/// A `Resolved` answer carrying only what the write path reads.
///
/// `resolve_for_pair` reads `provider_symbol` and nothing else; `ticker`, `name` and
/// `security_type` belong to the lookup route and to the staged import, not to this route.
fn resolved(provider_symbol: &str) -> ResolveOutcome {
    ResolveOutcome::Resolved {
        provider_symbol: provider_symbol.into(),
        ticker: None,
        name: None,
        security_type: None,
    }
}

/// The asset's identity row as `(source, provider_symbol)`, or `None` when it has none.
async fn stored_identity(pool: &backend_rust::db::DbPool, asset_id: i64) -> Option<(String, String)> {
    sqlx::query_as::<_, (String, String)>(
        "SELECT source, provider_symbol FROM asset_pricing_identity WHERE asset_id = $1")
        .bind(asset_id).fetch_optional(pool).await.unwrap()
}

async fn stored_asset(pool: &backend_rust::db::DbPool, asset_id: i64) -> (Option<String>, Option<String>, String) {
    sqlx::query_as::<_, (Option<String>, Option<String>, String)>(
        "SELECT isin, exchange, currency FROM assets WHERE id = $1")
        .bind(asset_id).fetch_one(pool).await.unwrap()
}

#[rocket::async_test]
async fn a_junk_isin_on_patch_is_a_400_and_writes_nothing() {
    // The route upper-cased and stored whatever the body said, so `{"isin":"junk"}` left an
    // asset carrying `JUNK` — the state create's `IsinInvalid` refusal exists to prevent.
    let (pool, uid) = db_with_user("patch-isin-junk").await;
    let pid = seed_portfolio(&pool, uid, "Patch Junk ISIN", "EUR").await;
    let aid = common::seed_asset_identity(&pool, pid, "GTQ1", "Invesco", Some("IE00BK5BZW84"), Some("XETR")).await;
    let client = rocket::local::asynchronous::Client::tracked(
        build_rocket_with_identity(pool.clone(), uid, FakeResolver::always(resolved("VWCE.DE")))
    ).await.unwrap();

    let resp = client.patch(format!("/api/portfolios/{pid}/assets/{aid}"))
        .header(common::session_header())
        .json(&serde_json::json!({"currency": "EUR", "isin": "junk"}))
        .dispatch().await;
    assert_eq!(resp.status(), Status::BadRequest);

    // *Nothing* was written, including the currency the body also carried: the refusal happens
    // before the transaction opens, so a bad ISIN cannot ride in on an otherwise valid edit.
    let (isin, exchange, currency) = stored_asset(&pool, aid).await;
    assert_eq!(isin.as_deref(), Some("IE00BK5BZW84"), "the stored ISIN outlives a refused one");
    assert_eq!(exchange.as_deref(), Some("XETR"));
    assert_eq!(currency, "USD", "a refused PATCH writes no field, not even the valid one");
}

#[rocket::async_test]
async fn an_isin_another_asset_in_the_portfolio_already_carries_is_a_409() {
    let (pool, uid) = db_with_user("patch-isin-taken").await;
    let pid = seed_portfolio(&pool, uid, "Patch ISIN Taken", "EUR").await;
    common::seed_asset_identity(&pool, pid, "VWCE", "Vanguard", Some("IE00BK5BZW84"), Some("XETR")).await;
    let aid = common::seed_asset_identity(&pool, pid, "VWRL", "Vanguard", Some("IE00B3RBWM25"), Some("XETR")).await;
    let client = rocket::local::asynchronous::Client::tracked(
        build_rocket_with_identity(pool.clone(), uid, FakeResolver::always(resolved("X")))
    ).await.unwrap();

    let resp = client.patch(format!("/api/portfolios/{pid}/assets/{aid}"))
        .header(common::session_header())
        .json(&serde_json::json!({"currency": "EUR", "isin": "IE00BK5BZW84"}))
        .dispatch().await;
    assert_eq!(resp.status(), Status::Conflict);
    let (isin, _exchange, currency) = stored_asset(&pool, aid).await;
    assert_eq!(isin.as_deref(), Some("IE00B3RBWM25"), "the refused ISIN was not stored");
    assert_eq!(currency, "USD", "and nothing else was written either");

    // The same body is fine when the ISIN is the one this asset already carries. Without the
    // self-exclusion every honest re-save of an asset's own ISIN would answer 409.
    let resp = client.patch(format!("/api/portfolios/{pid}/assets/{aid}"))
        .header(common::session_header())
        .json(&serde_json::json!({"currency": "EUR", "isin": "IE00B3RBWM25"}))
        .dispatch().await;
    assert_eq!(resp.status(), Status::Ok, "an asset colliding with itself is not a collision");
    assert_eq!(stored_asset(&pool, aid).await.0.as_deref(), Some("IE00B3RBWM25"));
}

#[rocket::async_test]
async fn a_venue_only_patch_that_moves_an_asset_onto_a_taken_pair_is_a_409() {
    // The collision read used to run only `if let Some(isin) = &body_isin`, so a body naming
    // just the venue wrote the venue with no check at all. `ensure_isin_free` deliberately lets
    // one ISIN sit at two venues — (X, XETR) and (X, XAMS) are two instruments — so this body is
    // exactly how (X, XETR) ends up stored twice: two assets for one instrument at one venue,
    // the split cost basis the predicate exists to prevent, and two `known_identities` rows for
    // one key with an arbitrary winner. **The mutation this test fails on**: putting the guard
    // back under `if let Some(isin) = &body_isin` (or passing it `body_exchange` instead of the
    // effective venue) answers 200 here and stores XETR.
    let (pool, uid) = db_with_user("patch-venue-collision").await;
    let pid = seed_portfolio(&pool, uid, "Patch Venue Collision", "EUR").await;
    common::seed_asset_identity(&pool, pid, "VWCE", "Vanguard", Some("IE00BK5BZW84"), Some("XETR")).await;
    let bid = common::seed_asset_identity(&pool, pid, "GTQ1", "Invesco", Some("IE00BK5BZW84"), Some("XAMS")).await;
    let client = rocket::local::asynchronous::Client::tracked(
        build_rocket_with_identity(pool.clone(), uid, FakeResolver::always(resolved("SHOULD-NOT-BE-STORED")))
    ).await.unwrap();

    let resp = client.patch(format!("/api/portfolios/{pid}/assets/{bid}"))
        .header(common::session_header())
        .json(&serde_json::json!({"currency": "EUR", "exchange": "XETR"}))
        .dispatch().await;
    assert_eq!(resp.status(), Status::Conflict, "the effective pair (IE00BK5BZW84, XETR) is taken");

    let (isin, exchange, currency) = stored_asset(&pool, bid).await;
    assert_eq!(exchange.as_deref(), Some("XAMS"), "the venue the body named was not written");
    assert_eq!(isin.as_deref(), Some("IE00BK5BZW84"));
    assert_eq!(currency, "USD", "a refused PATCH writes no field, not even the currency");
    assert!(stored_identity(&pool, bid).await.is_none(),
        "the guard runs before the resolve, so a refused edit spends no provider request");

    // The same body naming the venue the row already carries is still an ordinary edit: the read
    // excludes this asset, so an asset never collides with itself.
    let resp = client.patch(format!("/api/portfolios/{pid}/assets/{bid}"))
        .header(common::session_header())
        .json(&serde_json::json!({"currency": "EUR", "exchange": "XAMS"}))
        .dispatch().await;
    assert_eq!(resp.status(), Status::Ok, "re-stating a row's own pair is not a collision");
    assert_eq!(stored_asset(&pool, bid).await.1.as_deref(), Some("XAMS"));
}

#[rocket::async_test]
async fn a_venue_only_patch_re_resolves_against_the_stored_isin() {
    // The body names no ISIN, and `resolve_for_pair` answers `None` for an empty one, so this
    // PATCH used to update `assets.exchange` and nothing else: the asset ended up claiming a
    // venue its stored `provider_symbol` was never derived from.
    let (pool, uid) = db_with_user("patch-venue-only").await;
    let pid = seed_portfolio(&pool, uid, "Patch Venue Only", "EUR").await;
    let aid = common::seed_asset_identity(&pool, pid, "GTQ1", "Invesco", Some("IE00BK5BZW84"), Some("XETR")).await;
    // One ISIN, three venues, three different answers. A resolver that answered the same for
    // every venue could not tell a re-resolve from a no-op, which is the bug this test is for.
    let resolver = FakeResolver::new_per_venue(vec![
        ("IE00BK5BZW84", Some("XETR"), resolved("VWCE.DE")),
        ("IE00BK5BZW84", Some("XAMS"), resolved("VWCE.NL")),
        ("IE00BK5BZW84", None, resolved("VWCE")),
    ]);
    let client = rocket::local::asynchronous::Client::tracked(
        build_rocket_with_identity(pool.clone(), uid, resolver)).await.unwrap();

    let resp = client.patch(format!("/api/portfolios/{pid}/assets/{aid}"))
        .header(common::session_header())
        .json(&serde_json::json!({"currency": "EUR", "exchange": "XAMS"}))
        .dispatch().await;
    assert_eq!(resp.status(), Status::Ok);

    let (exchange,): (Option<String>,) = sqlx::query_as("SELECT exchange FROM assets WHERE id = $1")
        .bind(aid).fetch_one(&pool).await.unwrap();
    assert_eq!(exchange.as_deref(), Some("XAMS"), "the venue itself is still written");
    let (source, provider_symbol) = stored_identity(&pool, aid).await
        .expect("a venue edit stores an identity row");
    assert_eq!(source, "human", "a venue the human chose outranks later automation (D3)");
    assert_eq!(provider_symbol, "VWCE.NL",
        "the symbol comes from (stored isin, the venue the body named), not from the venue \
         stored before it and not from no venue at all");
}

#[rocket::async_test]
async fn an_isin_only_patch_actually_writes_the_isin() {
    // The ISIN `UPDATE` used to sit inside `if let Some(venue)`, so this body answered 200 and
    // changed nothing — on the route the spec names as the repair path for exactly such a row.
    let (pool, uid) = db_with_user("patch-isin-only").await;
    let pid = seed_portfolio(&pool, uid, "Patch ISIN Only", "EUR").await;
    let aid = common::seed_asset_identity(&pool, pid, "AAPL", "Apple", None, None).await;
    let resolver = FakeResolver::new_per_venue(vec![
        ("US0378331005", None, resolved("AAPL")),
        ("US0378331005", Some("XNAS"), resolved("AAPL.US")),
    ]);
    let client = rocket::local::asynchronous::Client::tracked(
        build_rocket_with_identity(pool.clone(), uid, resolver)).await.unwrap();

    let resp = client.patch(format!("/api/portfolios/{pid}/assets/{aid}"))
        .header(common::session_header())
        .json(&serde_json::json!({"currency": "EUR", "isin": "US0378331005"}))
        .dispatch().await;
    assert_eq!(resp.status(), Status::Ok);
    assert_eq!(stored_asset(&pool, aid).await.0.as_deref(), Some("US0378331005"),
        "the ISIN the body named is the ISIN the row carries");

    let (source, provider_symbol) = stored_identity(&pool, aid).await
        .expect("the new ISIN resolved, so an identity row exists");
    assert_eq!(provider_symbol, "AAPL", "no venue was stated, so none was asked about");
    assert_eq!(source, "isin-unique", "no venue in the effective pair means no human choice");
}

#[rocket::async_test]
async fn an_empty_exchange_on_patch_is_absent_not_a_clear_and_not_a_400() {
    // "The statement did not say" is what an empty venue means on create, and it means the same
    // here: not a 400, and not a way to blank the column.
    let (pool, uid) = db_with_user("patch-empty-venue").await;
    let pid = seed_portfolio(&pool, uid, "Patch Empty Venue", "EUR").await;
    let aid = common::seed_asset_identity(&pool, pid, "GTQ1", "Invesco", Some("IE00BK5BZW84"), Some("XETR")).await;
    common::seed_identity(&pool, aid, "openfigi", "VWCE", "isin-unique").await;
    let client = rocket::local::asynchronous::Client::tracked(
        build_rocket_with_identity(pool.clone(), uid, FakeResolver::always(resolved("SHOULD-NOT-BE-STORED")))
    ).await.unwrap();

    let resp = client.patch(format!("/api/portfolios/{pid}/assets/{aid}"))
        .header(common::session_header())
        .json(&serde_json::json!({"currency": "EUR", "exchange": "  "}))
        .dispatch().await;
    assert_eq!(resp.status(), Status::Ok, "an empty venue is not a refusal");

    let (isin, exchange, currency) = stored_asset(&pool, aid).await;
    assert_eq!(currency, "EUR", "the currency edit the body did make still lands");
    assert_eq!(exchange.as_deref(), Some("XETR"), "an empty venue clears nothing");
    assert_eq!(isin.as_deref(), Some("IE00BK5BZW84"));
    assert_eq!(stored_identity(&pool, aid).await,
        Some(("isin-unique".to_string(), "VWCE".to_string())),
        "a body that said nothing about identity leaves the identity row alone");
}

#[tokio::test]
async fn test_create_transaction_invalid_date_returns_400() {
    let (pool, user) = db_with_user("test_create_transaction_invalid_date_returns_400").await;
    let port_id = seed_portfolio(&pool, user, "Invalid Date", "USD").await;
    let asset_id = seed_asset(&pool, port_id, "INVALID", "Invalid Asset").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    // Test date from year 11 AD
    // Money is a quoted string here, not a number. The write codec refuses JSON numbers
    // because they have already been through an `f64` by the time they become a `Decimal`,
    // and these columns are cost basis — see `tests/strict_decimal_test.rs` for the rule
    // and `db_types::strict_decimal_json` for why the response side stays lenient.
    let body = Json(serde_json::json!({
        "type": "BUY",
        "quantity": "10",
        "price": "150",
        "fee": "5",
        "date": "0011-11-21T11:37:21Z"
    }));

    let resp = client.post(format!("/api/portfolios/{}/assets/{}/transactions", port_id, asset_id))
        .header(rocket::http::ContentType::JSON)
        .body(body.to_string())
        .dispatch()
        .await;

    assert_eq!(resp.status(), Status::BadRequest);
}

#[tokio::test]
async fn test_update_asset_not_found() {
    let (pool, user) = db_with_user("test_update_asset_not_found").await;
    let port_id = seed_portfolio(&pool, user, "Update Asset 404", "USD").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let body = Json(serde_json::json!({
        "currency": "EUR"
    }));

    let resp = client.patch(format!("/api/portfolios/{}/assets/9999", port_id))
        .header(rocket::http::ContentType::JSON)
        .body(body.to_string())
        .dispatch()
        .await;

    assert_eq!(resp.status(), Status::NotFound);
}

#[tokio::test]
async fn test_create_asset_currency_detection_fallback() {
    let (pool, user) = db_with_user("test_create_asset_currency_detection_fallback").await;
    let port_id = seed_portfolio(&pool, user, "Detect Cur", "USD").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    // Send asset with empty currency — backend should detect from symbol
    let body = Json(serde_json::json!({
        "symbol": "SAP.DE",
        "name": "SAP SE",
        "asset_type": "STOCK",
        "sector": "Technology",
        "currency": "",
        "isin": "DE000BAY0017"
    }));

    let resp = client.post(format!("/api/portfolios/{}/assets", port_id))
        .header(rocket::http::ContentType::JSON)
        .body(body.to_string())
        .dispatch()
        .await;

    assert_eq!(resp.status(), Status::Ok);
    let body_str = resp.into_string().await.unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body_str).unwrap();
    assert_eq!(parsed["symbol"], "SAP.DE");
    assert_eq!(parsed["currency"], "EUR");
    assert_eq!(parsed["isin"], "DE000BAY0017");
}

#[tokio::test]
async fn test_create_asset_null_sector() {
    let (pool, user) = db_with_user("test_create_asset_null_sector").await;
    let port_id = seed_portfolio(&pool, user, "Null Sector", "USD").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    let body = Json(serde_json::json!({
        "symbol": "BTC-USD",
        "name": "Bitcoin",
        "asset_type": "CRYPTO",
        "sector": null,
        "currency": "USD",
        // A synthetic placeholder, but a shape- and check-digit-valid one: this test
        // round-trips the ISIN, so it has to survive validation. `is_valid_isin` now
        // computes the ISO 6166 digit, and the value this test used before (`BTC123456789`)
        // was twelve shape-valid characters with a wrong digit — exactly what the tightening
        // is there to refuse. `BTC123456783` is the same body with its correct digit.
        "isin": "BTC123456783"
    }));

    let resp = client.post(format!("/api/portfolios/{}/assets", port_id))
        .header(rocket::http::ContentType::JSON)
        .body(body.to_string())
        .dispatch()
        .await;

    assert_eq!(resp.status(), Status::Ok);
    let body_str = resp.into_string().await.unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&body_str).unwrap();
    assert_eq!(parsed["symbol"], "BTC-USD");
    assert_eq!(parsed["sector"], serde_json::Value::Null);
    assert_eq!(parsed["isin"], "BTC123456783");
    assert!(parsed["id"].is_number());
}

#[tokio::test]
async fn test_cross_portfolio_transaction_rejected() {
    let (pool, user) = db_with_user("test_cross_portfolio_transaction_rejected").await;
    let port_a = seed_portfolio(&pool, user, "Port A", "USD").await;
    let port_b = seed_portfolio(&pool, user, "Port B", "USD").await;
    let asset_id = seed_asset(&pool, port_a, "AAPL", "Apple").await;
    let rocket = build_rocket(pool, user);
    let client = Client::tracked(rocket).await.unwrap();

    // Try to add transaction via portfolio B's URL but asset belongs to A
    // Money is a quoted string here, not a number. The write codec refuses JSON numbers
    // because they have already been through an `f64` by the time they become a `Decimal`,
    // and these columns are cost basis — see `tests/strict_decimal_test.rs` for the rule
    // and `db_types::strict_decimal_json` for why the response side stays lenient.
    let body = Json(serde_json::json!({
        "type": "BUY",
        "quantity": "10",
        "price": "150",
        "fee": "5",
        "date": "2024-06-15T00:00:00Z"
    }));

    let resp = client.post(format!("/api/portfolios/{}/assets/{}/transactions", port_b, asset_id))
        .header(rocket::http::ContentType::JSON)
        .body(body.to_string())
        .dispatch()
        .await;

    assert_eq!(resp.status(), Status::NotFound);
}

/// A venue edit that resolves to a different provider symbol must drop the closes cached
/// under the old one. `asset_prices` is keyed by `asset_id`, so they would otherwise be
/// served as the new listing's history — and for a closed historical window, forever.
#[rocket::async_test]
async fn a_venue_edit_that_changes_the_symbol_drops_the_stale_closes() {
    let (pool, uid) = db_with_user("venue-edit-clears-prices").await;
    let pid = common::seed_portfolio(&pool, uid, "P", "EUR").await;
    let aid = common::seed_asset_identity(
        &pool,
        pid,
        "VWCE",
        "Vanguard FTSE All-World",
        Some("IE00BK5BZW84"),
        Some("XETR"),
    )
    .await;
    common::seed_identity(&pool, aid, "openfigi", "VWCE.DE", "human").await;
    common::seed_price(
        &pool,
        aid,
        chrono::NaiveDate::from_ymd_opt(2024, 1, 15).unwrap(),
        "84.20",
    )
    .await;
    let resolver = FakeResolver::new_per_venue(vec![(
        "IE00BK5BZW84",
        Some("XAMS"),
        ResolveOutcome::Resolved {
            provider_symbol: "VWCE.AS".into(),
            ticker: Some("VWCE".into()),
            name: Some("Vanguard".into()),
            security_type: Some("ETF".into()),
        },
    )]);
    let client = rocket::local::asynchronous::Client::tracked(build_rocket_with_identity(
        pool.clone(),
        uid,
        resolver,
    ))
    .await
    .unwrap();

    let resp = client
        .patch(format!("/api/portfolios/{pid}/assets/{aid}"))
        .header(common::session_header())
        .json(&serde_json::json!({"currency": "EUR", "exchange": "XAMS"}))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let body: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(body["exchange"], "XAMS", "the venue is readable on the wire");

    let (source, symbol): (String, String) = sqlx::query_as(
        "SELECT source, provider_symbol FROM asset_pricing_identity WHERE asset_id = $1",
    )
    .bind(aid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((source.as_str(), symbol.as_str()), ("human", "VWCE.AS"));

    let prices: i64 = sqlx::query_scalar("SELECT count(*) FROM asset_prices WHERE asset_id = $1")
        .bind(aid)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        prices, 0,
        "closes fetched under the old symbol must not be served as the new symbol's"
    );
}

/// The other half: a pair edit the provider cannot resolve must not keep the old row — it
/// describes a different instrument, and `known_identities` would then serve it to every
/// tenant through the new pair.
#[rocket::async_test]
async fn a_pair_edit_the_provider_cannot_resolve_clears_the_stale_identity() {
    let (pool, uid) = db_with_user("pair-edit-clears-identity").await;
    let pid = common::seed_portfolio(&pool, uid, "P", "EUR").await;
    let aid = common::seed_asset_identity(
        &pool,
        pid,
        "VWCE",
        "Vanguard FTSE All-World",
        Some("IE00BK5BZW84"),
        Some("XETR"),
    )
    .await;
    common::seed_identity(&pool, aid, "openfigi", "VWCE.DE", "human").await;
    common::seed_price(
        &pool,
        aid,
        chrono::NaiveDate::from_ymd_opt(2024, 1, 15).unwrap(),
        "84.20",
    )
    .await;
    let client = rocket::local::asynchronous::Client::tracked(build_rocket_with_identity(
        pool.clone(),
        uid,
        FakeResolver::always(ResolveOutcome::ProviderDown),
    ))
    .await
    .unwrap();

    let resp = client
        .patch(format!("/api/portfolios/{pid}/assets/{aid}"))
        .header(common::session_header())
        .json(&serde_json::json!({"currency": "EUR", "isin": "IE00B3LQBW43"}))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let body: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(body["isin"], "IE00B3LQBW43");
    let warnings = body["warnings"].as_array().expect("warnings is an array");
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().unwrap_or_default().contains("could not resolve")),
        "the caller must be told the asset is priced by its label now: {warnings:?}"
    );

    let identities: i64 =
        sqlx::query_scalar("SELECT count(*) FROM asset_pricing_identity WHERE asset_id = $1")
            .bind(aid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        identities, 0,
        "an unresolved pair must not keep the previous instrument's symbol"
    );
    let prices: i64 = sqlx::query_scalar("SELECT count(*) FROM asset_prices WHERE asset_id = $1")
        .bind(aid)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(prices, 0, "and its closes belong to the old instrument too");
}

/// A create reuses an identity the table already holds, for any tenant, instead of paying a
/// provider request for it again.
#[rocket::async_test]
async fn a_create_reuses_an_identity_from_another_portfolio() {
    let (pool, uid) = db_with_user("create-table-first").await;
    let known_portfolio = common::seed_portfolio(&pool, uid, "Known", "EUR").await;
    let known_asset = common::seed_asset_identity(
        &pool,
        known_portfolio,
        "VWCE",
        "Vanguard",
        Some("IE00BK5BZW84"),
        Some("XETR"),
    )
    .await;
    common::seed_identity(&pool, known_asset, "openfigi", "VWCE.DE", "human").await;

    let target = common::seed_portfolio(&pool, uid, "Target", "EUR").await;
    let resolver = FakeResolver::always(ResolveOutcome::ProviderDown);
    let client = rocket::local::asynchronous::Client::tracked(build_rocket_with_identity(
        pool.clone(),
        uid,
        resolver,
    ))
    .await
    .unwrap();

    let resp = client
        .post(format!("/api/portfolios/{target}/assets"))
        .header(common::session_header())
        .json(&serde_json::json!({
            "symbol": "VWCE",
            "name": "Vanguard",
            "asset_type": "ETF",
            "currency": "EUR",
            "isin": "IE00BK5BZW84",
            "exchange": "XETR",
        }))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);

    let (symbol, source): (String, String) = sqlx::query_as(
        "SELECT i.provider_symbol, i.source
           FROM asset_pricing_identity i
           JOIN assets a ON a.id = i.asset_id
          WHERE a.portfolio_id = $1",
    )
    .bind(target)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((symbol.as_str(), source.as_str()), ("VWCE.DE", "human"));
}

/// A create that could not resolve says so, so a 429 during a large import is visible on the
/// row instead of silently producing a label-priced asset.
#[rocket::async_test]
async fn a_create_that_could_not_resolve_warns_that_it_is_priced_by_its_label() {
    let (pool, uid) = db_with_user("create-unresolved-warns").await;
    let pid = common::seed_portfolio(&pool, uid, "P", "EUR").await;
    let client = rocket::local::asynchronous::Client::tracked(build_rocket_with_identity(
        pool,
        uid,
        FakeResolver::always(ResolveOutcome::ProviderDown),
    ))
    .await
    .unwrap();

    let resp = client
        .post(format!("/api/portfolios/{pid}/assets"))
        .header(common::session_header())
        .json(&serde_json::json!({
            "symbol": "VWCE",
            "name": "Vanguard",
            "asset_type": "ETF",
            "currency": "EUR",
            "isin": "IE00BK5BZW84",
        }))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let body: serde_json::Value = resp.into_json().await.unwrap();
    let warnings = body["warnings"].as_array().expect("warnings is an array");
    assert!(
        warnings.iter().any(|w| w
            .as_str()
            .unwrap_or_default()
            .contains("could not resolve")),
        "the row must say it will be priced by its label: {warnings:?}"
    );
}
