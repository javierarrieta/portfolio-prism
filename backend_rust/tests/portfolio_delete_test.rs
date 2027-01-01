mod common;

use common::{
    build_rocket, db_with_user, seed_asset, seed_portfolio, seed_transaction_with_provenance,
};
use rocket::http::Status;
use rocket::local::asynchronous::Client;

#[tokio::test]
async fn provenance_and_asset_conflicts_return_their_own_409_codes() {
    let (pool, user) = db_with_user("portfolio_delete_conflicts").await;
    let origin = seed_portfolio(&pool, user, "Origin", "USD").await;
    let holder = seed_portfolio(&pool, user, "Holder", "USD").await;
    let asset = seed_asset(&pool, holder, "VTI", "Vanguard").await;
    // A transaction in Holder whose provenance is the empty Origin portfolio:
    // provenance now blocks deleting Origin.
    let tx = seed_transaction_with_provenance(
        &pool, asset, "BUY", 1.0, 100.0, 0.0, "2024-06-15T00:00:00Z", origin,
    )
    .await;
    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();
    let session = common::session_header();

    let resp = client
        .delete(format!("/api/portfolios/{origin}"))
        .header(session.clone())
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Conflict);
    let body: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(body["error"], "portfolio_provenance_references");
    assert_eq!(body["transactions"], 1);
    assert!(body["detail"].as_str().unwrap().contains("Origin"));

    // Holder has both an asset and provenance; provenance must win over portfolio_has_assets.
    seed_transaction_with_provenance(
        &pool, asset, "BUY", 1.0, 100.0, 0.0, "2024-06-16T00:00:00Z", holder,
    )
    .await;
    let resp = client
        .delete(format!("/api/portfolios/{holder}"))
        .header(session.clone())
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Conflict);
    assert_eq!(
        resp.into_json::<serde_json::Value>().await.unwrap()["error"],
        "portfolio_provenance_references"
    );

    // An empty-without-provenance portfolio with an asset returns portfolio_has_assets.
    let plain = seed_portfolio(&pool, user, "Plain", "USD").await;
    seed_asset(&pool, plain, "BND", "Bonds").await;
    let resp = client
        .delete(format!("/api/portfolios/{plain}"))
        .header(session.clone())
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Conflict);
    assert_eq!(
        resp.into_json::<serde_json::Value>().await.unwrap()["error"],
        "portfolio_has_assets"
    );

    // Removing the referencing transaction makes Origin deletable.
    let resp = client
        .delete(format!("/api/transactions/{tx}"))
        .header(session.clone())
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::NoContent);
    let resp = client
        .delete(format!("/api/portfolios/{origin}"))
        .header(session)
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::NoContent);
}
