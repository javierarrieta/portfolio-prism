mod common;

use backend_rust::services::identity::{Candidate, FakeResolver, ResolveOutcome};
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
    // 429: the cap is checked before anything is charged, so a batch the endpoint will refuse
    // never spends the user's provider budget.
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
async fn a_candidate_carries_the_mic_for_a_1_to_1_code_and_none_for_us() {
    // The picker's create payload must send `mic`, not `exch_code`: `XMIL` is what
    // `normalise_mic` accepts, `IM` is not, and `US` names three venues at once.
    let (pool, uid) = db_with_user("route-candidate-mic").await;
    let client = rocket::local::asynchronous::Client::tracked(build_rocket_with_identity(
        pool,
        uid,
        FakeResolver::new(vec![(
            vec!["IE00BK5BQT80"],
            ResolveOutcome::Ambiguous(vec![
                Candidate {
                    provider_symbol: "VWCE.MI".into(),
                    exch_code: "IM".into(),
                    mic: Some("XMIL".into()),
                    name: "Vanguard FTSE All-World".into(),
                },
                Candidate {
                    provider_symbol: "AAPL".into(),
                    exch_code: "US".into(),
                    mic: None,
                    name: "Apple Inc.".into(),
                },
            ]),
        )]),
    ))
    .await
    .unwrap();

    let resp = client
        .post("/api/assets/resolve-identity")
        .header(common::session_header())
        .json(&body(serde_json::json!([{
            "client_ref": "1",
            "isin": "IE00BK5BQT80",
            "exchange": "",
        }])))
        .dispatch()
        .await;
    assert_eq!(resp.status(), rocket::http::Status::Ok);
    let json: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(json["items"][0]["candidates"][0]["mic"], "XMIL");
    assert!(json["items"][0]["candidates"][1]["mic"].is_null());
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

/// The check digit for an 11-character ISIN body. Tests that need *distinct* valid ISINs
/// build them here rather than hard-coding a hundred: the charge is per distinct pair, so
/// the count of instruments is the quantity under test.
fn isin_with_check_digit(body: &str) -> String {
    assert_eq!(body.len(), 11, "an ISIN body is 11 characters before its check digit");
    let mut digits = String::new();
    for c in body.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
        } else {
            let value = c.to_ascii_uppercase() as u32 - 'A' as u32 + 10;
            digits.push_str(&value.to_string());
        }
    }
    // The check digit is appended, so the rightmost body digit is the first doubled one.
    let mut sum = 0u32;
    let mut double = true;
    for ch in digits.chars().rev() {
        let mut d = ch.to_digit(10).expect("translated to digits");
        if double {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
        double = !double;
    }
    format!("{body}{}", (10 - sum % 10) % 10)
}

#[test]
fn the_check_digit_helper_builds_valid_isins() {
    assert_eq!(isin_with_check_digit("US037833100"), "US0378331005");
}

#[rocket::async_test]
async fn a_preview_that_costs_the_whole_burst_rate_limits_the_next_one_with_a_retry_after() {
    // D4: the bucket is per user, and the response says when, because a UI that spins is a
    // UI that believes the provider is at fault. The charge is the number of provider
    // requests the *distinct* pairs need, so this batch has to name 100 different ISINs to
    // cost the ten-request burst; one ISIN repeated is a single request.
    let (pool, uid) = db_with_user("route-bucket").await;
    let client = rocket::local::asynchronous::Client::tracked(build_rocket_with_identity(
        pool,
        uid,
        FakeResolver::always(ResolveOutcome::NoUniversalId),
    ))
    .await
    .unwrap();

    let items: Vec<serde_json::Value> = (0..100)
        .map(|i| {
            serde_json::json!({
                "client_ref": format!("r{i}"),
                "isin": isin_with_check_digit(&format!("US{i:09}")),
                "exchange": "",
            })
        })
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
            "isin": isin_with_check_digit("US594918104"),
            "exchange": "",
        }])))
        .dispatch()
        .await;
    assert_eq!(resp.status(), rocket::http::Status::TooManyRequests);
    assert!(resp.headers().get_one("Retry-After").is_some());
}

#[rocket::async_test]
async fn a_hundred_rows_naming_one_instrument_cost_one_request() {
    // The other half of the charge rule, and the reason a 100-row statement can be
    // previewed at all: `provider_requests` over the row count charged ten requests (the
    // entire minute) for a batch `resolve_many` answers with one, so a re-preview of the
    // same file was refused and a fully table-answered one was refused too.
    let (pool, uid) = db_with_user("route-dedupe-charge").await;
    let client = rocket::local::asynchronous::Client::tracked(build_rocket_with_identity(
        pool,
        uid,
        FakeResolver::always(ResolveOutcome::NoUniversalId),
    ))
    .await
    .unwrap();

    let items: Vec<serde_json::Value> = (0..100)
        .map(|i| {
            serde_json::json!({
                "client_ref": format!("r{i}"),
                "isin": "US0378331005",
                "exchange": "",
            })
        })
        .collect();
    let resp = client
        .post("/api/assets/resolve-identity")
        .header(common::session_header())
        .json(&body(serde_json::Value::Array(items)))
        .dispatch()
        .await;
    assert_eq!(resp.status(), rocket::http::Status::Ok);

    // Nine of the ten requests are still there, so a second preview naming a handful of
    // instruments is served rather than refused.
    let resp = client
        .post("/api/assets/resolve-identity")
        .header(common::session_header())
        .json(&body(serde_json::json!([{
            "client_ref": "x",
            "isin": "IE00BK5BZW84",
            "exchange": "",
        }])))
        .dispatch()
        .await;
    assert_eq!(
        resp.status(),
        rocket::http::Status::Ok,
        "one instrument must not cost the whole minute"
    );
}

#[rocket::async_test]
async fn a_junk_venue_spends_no_provider_budget() {
    // Validation runs before the charge, so a file whose exchange column is wrong is a 400
    // that leaves the user's minute intact. The old order spent the burst and then answered
    // 400, so fixing the file was followed by a 429.
    let (pool, uid) = db_with_user("route-junk-venue-charge").await;
    let client = rocket::local::asynchronous::Client::tracked(build_rocket_with_identity(
        pool,
        uid,
        FakeResolver::always(ResolveOutcome::NoUniversalId),
    ))
    .await
    .unwrap();

    for _ in 0..10 {
        let resp = client
            .post("/api/assets/resolve-identity")
            .header(common::session_header())
            .json(&body(serde_json::json!([{
                "client_ref": "r",
                "isin": "US0378331005",
                "exchange": "Frankfurt",
            }])))
            .dispatch()
            .await;
        assert_eq!(resp.status(), rocket::http::Status::BadRequest);
    }

    let resp = client
        .post("/api/assets/resolve-identity")
        .header(common::session_header())
        .json(&body(serde_json::json!([{
            "client_ref": "r",
            "isin": "US0378331005",
            "exchange": "XNAS",
        }])))
        .dispatch()
        .await;
    assert_eq!(
        resp.status(),
        rocket::http::Status::Ok,
        "ten refused requests must not have spent the budget"
    );
}
