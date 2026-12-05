mod common;

use backend_rust::services::identity::{FakeResolver, ResolveOutcome};
use common::{build_rocket_with_identity, db_with_user};

fn body(items: serde_json::Value) -> serde_json::Value {
    serde_json::json!({ "items": items })
}

#[rocket::async_test]
async fn the_cap_answers_422_and_a_junk_mic_answers_400() {
    let (pool, uid) = db_with_user("route-cap").await;
    let client = rocket::local::asynchronous::Client::tracked(build_rocket_with_identity(
        pool,
        uid,
        FakeResolver::always(ResolveOutcome::NoUniversalId),
    ))
    .await
    .unwrap();

    let too_many: Vec<serde_json::Value> = (0..101)
        .map(|i| serde_json::json!({"client_ref": format!("r{i}"), "isin": "", "exchange": ""}))
        .collect();
    let resp = client
        .post("/api/assets/resolve-identity")
        .header(common::session_header())
        .json(&body(serde_json::Value::Array(too_many)))
        .dispatch()
        .await;
    assert_eq!(resp.status(), rocket::http::Status::UnprocessableEntity);
    let json: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(json["max"], 100, "the refusal names the cap");

    // The same over-cap batch but every row carries a real ISIN must still be a 422, not a
    // 429: the cap is charged before it is checked, and 101 ISINs cost 11 requests against
    // a burst of 10, which the bucket refuses outright.
    let too_many_with_isins: Vec<serde_json::Value> = (0..101)
        .map(|i| serde_json::json!({ "client_ref": format!("r{i}"), "isin": "IE00BK5BZW84", "exchange": "" }))
        .collect();
    let resp = client
        .post("/api/assets/resolve-identity")
        .header(common::session_header())
        .json(&body(serde_json::Value::Array(too_many_with_isins)))
        .dispatch()
        .await;
    assert_eq!(resp.status(), rocket::http::Status::UnprocessableEntity);
    let json: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(json["max"], 100, "the refusal names the cap");

    let resp = client
        .post("/api/assets/resolve-identity")
        .header(common::session_header())
        .json(&body(serde_json::json!([{
            "client_ref": "row-3",
            "isin": "US0378331005",
            "exchange": "12",
        }])))
        .dispatch()
        .await;
    assert_eq!(resp.status(), rocket::http::Status::BadRequest);
    let json: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(json["client_ref"], "row-3", "the refusal names the row");
}

#[rocket::async_test]
async fn a_provider_outage_is_a_200_with_unverified_rows() {
    // Review Focus 2 over HTTP: D5 has to survive the status code, not only the service.
    let (pool, uid) = db_with_user("route-outage").await;
    let client = rocket::local::asynchronous::Client::tracked(build_rocket_with_identity(
        pool,
        uid,
        FakeResolver::always(ResolveOutcome::ProviderDown),
    ))
    .await
    .unwrap();

    let resp = client
        .post("/api/assets/resolve-identity")
        .header(common::session_header())
        .json(&body(serde_json::json!([{
            "client_ref": "a",
            "isin": "IE00BK5BZW84",
            "exchange": "XETR",
        }])))
        .dispatch()
        .await;
    assert_eq!(resp.status(), rocket::http::Status::Ok);
    let json: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(json["provider_status"], "down");
    assert_eq!(json["unverified"], 1);
    assert_eq!(json["items"][0]["client_ref"], "a");
}

#[rocket::async_test]
async fn a_second_call_in_the_same_minute_is_rate_limited_with_a_retry_after() {
    // D4: the bucket is per user, and the response says when, because a UI that spins is a
    // UI that believes the provider is at fault.
    let (pool, uid) = db_with_user("route-bucket").await;
    let client = rocket::local::asynchronous::Client::tracked(build_rocket_with_identity(
        pool,
        uid,
        FakeResolver::always(ResolveOutcome::NoUniversalId),
    ))
    .await
    .unwrap();

    // One full-size preview spends the whole burst: 100 rows with a real ISIN cost ten
    // provider requests, which is the entire per-user burst. A second call — even a single
    // row — is refused until the bucket refills.
    let items: Vec<serde_json::Value> = (0..100)
        .map(|i| serde_json::json!({"client_ref": format!("r{i}"), "isin": "US0378331005", "exchange": ""}))
        .collect();
    let resp = client
        .post("/api/assets/resolve-identity")
        .header(common::session_header())
        .json(&body(serde_json::Value::Array(items)))
        .dispatch()
        .await;
    assert_eq!(resp.status(), rocket::http::Status::Ok);

    let resp = client
        .post("/api/assets/resolve-identity")
        .header(common::session_header())
        .json(&body(serde_json::json!([{
            "client_ref": "x",
            "isin": "US0378331005",
            "exchange": "",
        }])))
        .dispatch()
        .await;
    assert_eq!(resp.status(), rocket::http::Status::TooManyRequests);
    assert!(resp.headers().get_one("Retry-After").is_some());
}
