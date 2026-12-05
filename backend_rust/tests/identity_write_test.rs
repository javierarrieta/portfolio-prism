mod common;

use backend_rust::services::identity::{FakeResolver, ResolveOutcome};
use common::{build_rocket_with_identity, db_with_user};

#[rocket::async_test]
async fn a_human_venue_is_stored_as_human() {
    // D3 of the identity spec becomes reachable here: until this slice nothing could write
    // source='human', so the precedence rule protected a state nobody could create.
    let (pool, uid) = db_with_user("write-human").await;
    let pid = common::seed_portfolio(&pool, uid, "P", "EUR").await;
    let resolver = FakeResolver::new(vec![(
        vec!["IE00BK5BZW84"],
        ResolveOutcome::Resolved {
            provider_symbol: "VWCE.DE".into(),
            ticker: Some("VWCE".into()),
            name: Some("Vanguard FTSE All-World".into()),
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
        .post(format!("/api/portfolios/{pid}/assets"))
        .header(common::session_header())
        .json(&serde_json::json!({
            "symbol": "VWCE", "name": "Vanguard FTSE All-World", "asset_type": "ETF",
            "sector": null, "currency": "EUR",
            "isin": "IE00BK5BZW84", "exchange": "XETR"
        }))
        .dispatch()
        .await;
    assert_eq!(resp.status(), rocket::http::Status::Ok);

    let (source, provider_symbol): (String, String) = sqlx::query_as(
        "SELECT i.source, i.provider_symbol FROM asset_pricing_identity i
           JOIN assets a ON a.id = i.asset_id WHERE a.portfolio_id = $1",
    )
    .bind(pid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(source, "human", "the venue came from the request");
    assert_eq!(provider_symbol, "VWCE.DE");
}

#[rocket::async_test]
async fn a_client_cannot_supply_the_provider_symbol() {
    // The mutation test D3 owes: this must fail if the field ever starts being honoured.
    let (pool, uid) = db_with_user("write-echo").await;
    let pid = common::seed_portfolio(&pool, uid, "P", "EUR").await;
    let resolver = FakeResolver::new(vec![(
        vec!["IE00BK5BZW84"],
        ResolveOutcome::Resolved {
            provider_symbol: "VWCE.DE".into(),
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
        .post(format!("/api/portfolios/{pid}/assets"))
        .header(common::session_header())
        .json(&serde_json::json!({
            "symbol": "VWCE", "name": "Vanguard", "asset_type": "ETF", "sector": null,
            "currency": "EUR", "isin": "IE00BK5BZW84", "exchange": "XETR",
            "provider_symbol": "ATTACKER.PWN"
        }))
        .dispatch()
        .await;
    assert_eq!(resp.status(), rocket::http::Status::Ok);

    let (stored,): (String,) = sqlx::query_as(
        "SELECT i.provider_symbol FROM asset_pricing_identity i
           JOIN assets a ON a.id = i.asset_id WHERE a.portfolio_id = $1",
    )
    .bind(pid)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        stored, "VWCE.DE",
        "the resolved provider symbol is what must be stored, not a client-supplied one"
    );
    assert_ne!(
        stored, "ATTACKER.PWN",
        "a client-supplied provider symbol reached the identity table: {stored}"
    );
}
