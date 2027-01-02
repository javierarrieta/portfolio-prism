mod common;

use backend_rust::api_routes::portfolios::ApiFailure;
use backend_rust::db::DbPool;
use backend_rust::services::move_assets::MoveError;
use common::{
    build_rocket, db_with_user, seed_asset, seed_asset_currency, seed_portfolio, seed_split_sync,
    seed_transaction_at, seed_user,
};
use rocket::http::{ContentType, Header, HeaderMap, Status};
use rocket::local::asynchronous::Client;
use serde_json::{Value, json};

async fn request_move(
    client: &Client,
    source_portfolio_id: i64,
    asset_id: i64,
    body: &str,
) -> (Status, HeaderMap<'static>, Value) {
    let response = client
        .post(format!(
            "/api/portfolios/{source_portfolio_id}/assets/{asset_id}/move"
        ))
        .header(common::session_header())
        .header(ContentType::JSON)
        .body(body.to_string())
        .dispatch()
        .await;
    let status = response.status();
    let mut headers = HeaderMap::new();
    for header in response.headers().iter() {
        headers.add(Header::new(
            header.name().to_string(),
            header.value().to_string(),
        ));
    }
    let text = response.into_string().await.unwrap();
    let body = serde_json::from_str(&text).unwrap_or(Value::Null);
    (status, headers, body)
}

async fn snapshot(pool: &DbPool) -> String {
    let portfolios: Vec<(i64, String, Option<String>, String, String, Option<i64>)> =
        sqlx::query_as(
            "SELECT id, name, description, currency, base_currency, owner_id FROM portfolios ORDER BY id",
        )
        .fetch_all(pool).await.unwrap();
    let assets: Vec<(i64, i64, String, String, String, Option<String>, String, Option<String>, Option<String>)> =
        sqlx::query_as(
            "SELECT id, portfolio_id, symbol, name, asset_type, sector, currency, isin, exchange FROM assets ORDER BY id",
        )
        .fetch_all(pool).await.unwrap();
    let transactions: Vec<(i64, i64, String, String, String, String, chrono::DateTime<chrono::Utc>, i64)> =
        sqlx::query_as(
            "SELECT id, asset_id, type, quantity, price, fee, date, provenance_portfolio_id FROM transactions ORDER BY id",
        )
        .fetch_all(pool).await.unwrap();
    let sync: Vec<(i64, chrono::NaiveDate, Option<chrono::NaiveDate>)> = sqlx::query_as(
        "SELECT asset_id, last_synced_at, covered_from FROM split_sync ORDER BY asset_id",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let identities: Vec<(i64, String, String, String)> = sqlx::query_as(
        "SELECT asset_id, provider, provider_symbol, source FROM asset_pricing_identity ORDER BY asset_id, provider",
    )
    .fetch_all(pool).await.unwrap();
    let prices: Vec<(i64, chrono::NaiveDate, String)> = sqlx::query_as(
        "SELECT asset_id, date, close_price FROM asset_prices ORDER BY asset_id, date",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    format!("{portfolios:?}\n{assets:?}\n{transactions:?}\n{sync:?}\n{identities:?}\n{prices:?}")
}

#[tokio::test]
async fn move_route_returns_the_service_result_and_honors_source_survivor() {
    let (pool, user) = db_with_user("move_route_success").await;
    let source = seed_portfolio(&pool, user, "Source", "USD").await;
    let destination = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset(&pool, source, "VTI", "Vanguard").await;
    let dst = seed_asset(&pool, destination, "VTI", "Vanguard").await;
    seed_transaction_at(&pool, src, "BUY", 10.0, 100.0, 0.0, "2024-01-01T00:00:00Z").await;
    seed_transaction_at(&pool, dst, "BUY", 5.0, 120.0, 0.0, "2024-01-02T00:00:00Z").await;
    let client = Client::tracked(build_rocket(pool.clone(), user))
        .await
        .unwrap();
    let (status, _, body) = request_move(
        &client,
        source,
        src,
        &json!({"destination_portfolio_id": destination, "collision_survivor": "source"})
            .to_string(),
    )
    .await;
    assert_eq!(status, Status::Ok, "{body}");
    assert_eq!(body["source_portfolio_id"], source);
    assert_eq!(body["destination_portfolio_id"], destination);
    assert_eq!(body["surviving_asset_id"], src);
    assert_eq!(body["merged"], true);
    assert_eq!(body["transactions_reassigned"], 1);
    assert_eq!(body["duplicate_splits_removed"], 0);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT portfolio_id FROM assets WHERE id = $1")
            .bind(src)
            .fetch_one(&pool)
            .await
            .unwrap(),
        destination
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM assets WHERE id = $1")
            .bind(dst)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn another_users_source_destination_or_asset_is_a_404_not_found() {
    let (pool, owner) = db_with_user("move_route_access").await;
    let other = seed_user(&pool, "other").await;
    let owner_source = seed_portfolio(&pool, owner, "Owner source", "USD").await;
    let owner_destination = seed_portfolio(&pool, owner, "Owner destination", "USD").await;
    let owner_asset = seed_asset(&pool, owner_source, "VTI", "Vanguard").await;
    let other_source = seed_portfolio(&pool, other, "Other source", "USD").await;
    let other_asset = seed_asset(&pool, other_source, "VGT", "Vanguard Growth").await;
    let before = snapshot(&pool).await;
    let client = Client::tracked(build_rocket(pool.clone(), other))
        .await
        .unwrap();

    for (source, asset, destination) in [
        (owner_source, owner_asset, owner_destination),
        (other_source, other_asset, owner_destination),
        (other_source, owner_asset, owner_destination),
    ] {
        let (status, _, body) = request_move(
            &client,
            source,
            asset,
            &json!({"destination_portfolio_id": destination}).to_string(),
        )
        .await;
        assert_eq!(status, Status::NotFound, "{body}");
        assert_eq!(body["error"], "not_found");
    }
    assert_eq!(snapshot(&pool).await, before);
}

#[tokio::test]
async fn same_portfolio_and_invalid_bodies_have_stable_422_and_400_contracts() {
    let (pool, user) = db_with_user("move_route_bodies").await;
    let source = seed_portfolio(&pool, user, "Source", "USD").await;
    let destination = seed_portfolio(&pool, user, "Destination", "USD").await;
    let asset = seed_asset(&pool, source, "VTI", "Vanguard").await;
    let before = snapshot(&pool).await;
    let client = Client::tracked(build_rocket(pool.clone(), user))
        .await
        .unwrap();

    let (status, _, body) = request_move(
        &client,
        source,
        asset,
        &json!({"destination_portfolio_id": source}).to_string(),
    )
    .await;
    assert_eq!(status, Status::BadRequest);
    assert_eq!(body["error"], "same_portfolio");

    for (body_text, expected_error) in [
        ("{", "invalid_body"),
        ("[]", "invalid_body"),
        (
            &json!({"destination_portfolio_id": destination, "collision_survivor": "bogus"})
                .to_string(),
            "invalid_collision_survivor",
        ),
        (
            &json!({"destination_portfolio_id": destination, "collision_survivor": 7}).to_string(),
            "invalid_collision_survivor",
        ),
    ] {
        let (status, _, body) = request_move(&client, source, asset, body_text).await;
        assert_eq!(status, Status::UnprocessableEntity, "{body}");
        assert_eq!(body["error"], expected_error);
    }
    assert_eq!(snapshot(&pool).await, before);
}

#[tokio::test]
async fn identity_and_split_conflicts_return_409_and_roll_back_every_row() {
    let (pool, user) = db_with_user("move_route_identity_conflict").await;
    let source = seed_portfolio(&pool, user, "Source", "USD").await;
    let destination = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset(&pool, source, "VTI", "Vanguard").await;
    let _dst = seed_asset_currency(&pool, destination, "VTI", "Vanguard", "EUR").await;
    let before = snapshot(&pool).await;
    let client = Client::tracked(build_rocket(pool.clone(), user))
        .await
        .unwrap();
    let (status, _, body) = request_move(
        &client,
        source,
        src,
        &json!({"destination_portfolio_id": destination}).to_string(),
    )
    .await;
    assert_eq!(status, Status::Conflict);
    assert_eq!(body["error"], "ambiguous_identity");
    assert_eq!(snapshot(&pool).await, before);

    let (pool, user) = db_with_user("move_route_split_conflict").await;
    let source = seed_portfolio(&pool, user, "Source", "USD").await;
    let destination = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset(&pool, source, "VTI", "Vanguard").await;
    let dst = seed_asset(&pool, destination, "VTI", "Vanguard").await;
    seed_transaction_at(&pool, src, "SPLIT", 2.0, 1.0, 0.0, "2024-06-01T00:00:00Z").await;
    seed_transaction_at(&pool, dst, "SPLIT", 3.0, 1.0, 0.0, "2024-06-01T00:00:00Z").await;
    seed_split_sync(&pool, src).await;
    seed_split_sync(&pool, dst).await;
    let before = snapshot(&pool).await;
    let client = Client::tracked(build_rocket(pool.clone(), user))
        .await
        .unwrap();
    let (status, _, body) = request_move(
        &client,
        source,
        src,
        &json!({"destination_portfolio_id": destination}).to_string(),
    )
    .await;
    assert_eq!(status, Status::Conflict);
    assert_eq!(body["error"], "split_conflict");
    assert_eq!(snapshot(&pool).await, before);
}

#[rocket::get("/retry")]
async fn retry_probe() -> ApiFailure {
    ApiFailure::from_move_error(MoveError::Retryable)
}

#[tokio::test]
async fn retryable_move_error_is_a_503_with_retry_after_and_api_error_body() {
    let (pool, user) = db_with_user("move_route_retry").await;
    let rocket = build_rocket(pool, user).mount("/probe", rocket::routes![retry_probe]);
    let client = Client::tracked(rocket).await.unwrap();
    let response = client
        .get("/probe/retry")
        .header(common::session_header())
        .dispatch()
        .await;
    assert_eq!(response.status(), Status::ServiceUnavailable);
    assert_eq!(response.headers().get_one("Retry-After"), Some("2"));
    let body: Value = serde_json::from_str(&response.into_string().await.unwrap()).unwrap();
    assert_eq!(body["error"], "service_unavailable");
    assert!(
        body["detail"]
            .as_str()
            .is_some_and(|detail| !detail.is_empty())
    );
}

#[test]
fn move_route_and_its_schemas_are_published() {
    let document: Value = serde_json::from_str(&backend_rust::openapi::document_json()).unwrap();
    let path = "/api/portfolios/<source_portfolio_id>/assets/<asset_id>/move";
    let operation = &document["paths"][path]["post"];
    assert!(operation.is_object(), "missing move operation: {operation}");
    for status in ["200", "400", "404", "409", "422", "503", "500"] {
        assert!(
            operation["responses"][status].is_object(),
            "missing {status}: {operation}"
        );
    }
    for schema in ["MoveAssetRequest", "MoveAssetResponse", "CollisionSurvivor"] {
        assert!(
            document["components"]["schemas"][schema].is_object(),
            "missing schema {schema}"
        );
    }
}
