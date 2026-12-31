mod common;

use backend_rust::backup::export::{build, DbFailure};
use backend_rust::backup::restore::{apply, Mode};
use backend_rust::backup::{parse_and_validate, BackupConfig, BundleError};
use common::{
    build_rocket, db_with_user, seed_asset, seed_portfolio, seed_transaction, seed_transaction_at,
    seed_user,
};
use rocket::http::Status;
use rocket::local::asynchronous::Client;
use serde_json::{json, Value};

fn cross_portfolio_bundle() -> Value {
    json!({
        "format": "portfolio-prism-backup",
        "schema_version": 3,
        "created_at": "2026-01-01T00:00:00Z",
        "portfolios": [
            {
                "ref": "p-origin", "name": "Origin", "description": null,
                "currency": "USD", "base_currency": "USD", "assets": []
            },
            {
                "ref": "p-holder", "name": "Holder", "description": null,
                "currency": "USD", "base_currency": "USD",
                "assets": [{
                    "ref": "a-holder", "symbol": "VTI", "name": "Vanguard",
                    "asset_type": "STOCK", "sector": null, "currency": "USD",
                    "isin": null, "exchange": null,
                    "transactions": [{
                        "type": "BUY", "quantity": "1", "price": "100", "fee": "0",
                        "date": "2024-01-01T00:00:00Z",
                        "provenance_portfolio_ref": "p-origin"
                    }]
                }]
            }
        ]
    })
}

async fn row_counts(pool: &backend_rust::db::DbPool) -> (i64, i64, i64) {
    let portfolios = sqlx::query_scalar("SELECT COUNT(*) FROM portfolios")
        .fetch_one(pool)
        .await
        .unwrap();
    let assets = sqlx::query_scalar("SELECT COUNT(*) FROM assets")
        .fetch_one(pool)
        .await
        .unwrap();
    let transactions = sqlx::query_scalar("SELECT COUNT(*) FROM transactions")
        .fetch_one(pool)
        .await
        .unwrap();
    (portfolios, assets, transactions)
}

async fn export_response(client: &Client, ids: &str) -> (Status, Value) {
    let response = client
        .get(format!(
            "/api/backup/export?portfolio_ids={ids}&include_prices=0"
        ))
        .header(common::session_header())
        .dispatch()
        .await;
    let status = response.status();
    let body = response.into_json().await.unwrap();
    (status, body)
}

#[tokio::test]
async fn v3_export_uses_the_selected_portfolio_ref_for_cross_portfolio_provenance() {
    let (pool, user) = db_with_user("backup_v3_export_ref").await;
    let containing = seed_portfolio(&pool, user, "Containing", "USD").await;
    let origin = seed_portfolio(&pool, user, "Origin", "USD").await;
    let asset = seed_asset(&pool, containing, "VTI", "Vanguard").await;
    let tx = seed_transaction(&pool, asset, "BUY", 1.0, 100.0, 0.0).await;
    sqlx::query("UPDATE transactions SET provenance_portfolio_id = $1 WHERE id = $2")
        .bind(origin)
        .bind(tx)
        .execute(&pool)
        .await
        .unwrap();

    let bundle = build(&pool, user, &[containing, origin], false)
        .await
        .unwrap();
    assert_eq!(bundle.schema_version, 3);
    let containing_bundle = bundle
        .portfolios
        .iter()
        .find(|portfolio| portfolio.bundle_ref == format!("p{containing}"))
        .unwrap();
    assert_eq!(
        containing_bundle.assets[0].transactions[0].provenance_portfolio_ref,
        format!("p{origin}")
    );
    assert!(bundle
        .portfolios
        .iter()
        .any(|portfolio| portfolio.bundle_ref == format!("p{origin}")));
}

#[tokio::test]
async fn unselected_provenance_closure_is_422_and_lists_transitive_ids_without_writes() {
    let (pool, user) = db_with_user("backup_v3_unselected_closure").await;
    let selected = seed_portfolio(&pool, user, "Selected", "USD").await;
    let middle = seed_portfolio(&pool, user, "Middle", "USD").await;
    let last = seed_portfolio(&pool, user, "Last", "USD").await;
    let selected_asset = seed_asset(&pool, selected, "VTI", "Vanguard").await;
    let middle_asset = seed_asset(&pool, middle, "BND", "Bonds").await;
    let first = seed_transaction_at(
        &pool,
        selected_asset,
        "BUY",
        1.0,
        100.0,
        0.0,
        "2024-01-01T00:00:00Z",
    )
    .await;
    let second = seed_transaction_at(
        &pool,
        middle_asset,
        "BUY",
        2.0,
        50.0,
        0.0,
        "2024-01-02T00:00:00Z",
    )
    .await;
    sqlx::query("UPDATE transactions SET provenance_portfolio_id = $1 WHERE id = $2")
        .bind(middle)
        .bind(first)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE transactions SET provenance_portfolio_id = $1 WHERE id = $2")
        .bind(last)
        .bind(second)
        .execute(&pool)
        .await
        .unwrap();
    let before = row_counts(&pool).await;
    let client = Client::tracked(build_rocket(pool.clone(), user))
        .await
        .unwrap();

    let (status, body) = export_response(&client, &selected.to_string()).await;
    assert_eq!(status, Status::UnprocessableEntity, "{body}");
    let message = body["error"].as_str().unwrap();
    assert!(message.contains(&middle.to_string()), "{message}");
    assert!(message.contains(&last.to_string()), "{message}");
    assert_eq!(row_counts(&pool).await, before);
}

#[tokio::test]
async fn an_unowned_referenced_portfolio_is_a_generic_404() {
    let (pool, owner) = db_with_user("backup_v3_unowned_reference").await;
    let other = seed_user(&pool, "other-backup-owner").await;
    let selected = seed_portfolio(&pool, owner, "Selected", "USD").await;
    let other_portfolio = seed_portfolio(&pool, other, "Other", "USD").await;
    let asset = seed_asset(&pool, selected, "VTI", "Vanguard").await;
    let tx = seed_transaction(&pool, asset, "BUY", 1.0, 100.0, 0.0).await;
    sqlx::query("UPDATE transactions SET provenance_portfolio_id = $1 WHERE id = $2")
        .bind(other_portfolio)
        .bind(tx)
        .execute(&pool)
        .await
        .unwrap();
    let client = Client::tracked(build_rocket(pool.clone(), owner))
        .await
        .unwrap();

    let (status, body) = export_response(&client, &selected.to_string()).await;
    assert_eq!(status, Status::NotFound, "{body}");
    assert_eq!(body["error"], "portfolio not found");
}

#[tokio::test]
async fn direct_export_distinguishes_unselected_from_missing() {
    let (pool, user) = db_with_user("backup_v3_direct_errors").await;
    let selected = seed_portfolio(&pool, user, "Selected", "USD").await;
    let unselected = seed_portfolio(&pool, user, "Unselected", "USD").await;
    let asset = seed_asset(&pool, selected, "VTI", "Vanguard").await;
    let tx = seed_transaction(&pool, asset, "BUY", 1.0, 100.0, 0.0).await;
    sqlx::query("UPDATE transactions SET provenance_portfolio_id = $1 WHERE id = $2")
        .bind(unselected)
        .bind(tx)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        build(&pool, user, &[selected], false).await.unwrap_err(),
        DbFailure::Unselected(ids) if ids == vec![unselected]
    ));
}

#[tokio::test]
async fn v1_and_v2_upgrades_assign_the_containing_portfolio_ref() {
    for version in [1, 2] {
        let mut value = cross_portfolio_bundle();
        value["schema_version"] = json!(version);
        value["portfolios"][1]["assets"][0]["transactions"][0]
            .as_object_mut()
            .unwrap()
            .remove("provenance_portfolio_ref");
        let bundle = parse_and_validate(serde_json::to_string(&value).unwrap().as_bytes()).unwrap();
        assert_eq!(bundle.schema_version, 3);
        assert_eq!(
            bundle.portfolios[1].assets[0].transactions[0].provenance_portfolio_ref,
            "p-holder"
        );
    }
}

#[tokio::test]
async fn validation_rejects_empty_unknown_and_asset_ref_provenance_values() {
    for bad in ["", "not-a-portfolio", "a-holder"] {
        let mut value = cross_portfolio_bundle();
        value["portfolios"][1]["assets"][0]["transactions"][0]["provenance_portfolio_ref"] =
            json!(bad);
        let error =
            parse_and_validate(serde_json::to_string(&value).unwrap().as_bytes()).unwrap_err();
        match error {
            BundleError::Invalid(errors, _) => assert!(
                errors
                    .iter()
                    .any(|error| error.path.ends_with("provenance_portfolio_ref")),
                "wrong validation errors for {bad:?}: {errors:?}"
            ),
            other => panic!("expected invalid bundle for {bad:?}, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn copy_and_replace_restore_map_provenance_refs_to_new_portfolio_ids() {
    for mode in [Mode::Copy, Mode::Replace] {
        let caller = if mode == Mode::Copy {
            "backup_v3_restore_copy"
        } else {
            "backup_v3_restore_replace"
        };
        let (pool, user) = db_with_user(caller).await;
        if mode == Mode::Replace {
            let old = seed_portfolio(&pool, user, "Old", "USD").await;
            let old_asset = seed_asset(&pool, old, "OLD", "Old asset").await;
            seed_transaction(&pool, old_asset, "BUY", 1.0, 1.0, 0.0).await;
        }
        let bundle = parse_and_validate(
            serde_json::to_string(&cross_portfolio_bundle())
                .unwrap()
                .as_bytes(),
        )
        .unwrap();
        let cfg = BackupConfig::default();
        let outcome = apply(&pool, user, &bundle, mode, false, &cfg)
            .await
            .unwrap();
        let (asset_portfolio, provenance): (i64, i64) = sqlx::query_as(
            "SELECT a.portfolio_id, t.provenance_portfolio_id FROM transactions t JOIN assets a ON a.id = t.asset_id WHERE a.symbol = 'VTI'",
        ).fetch_one(&pool).await.unwrap();
        assert_eq!(
            provenance, outcome.portfolio_ids[0],
            "origin ref must map to the new origin id"
        );
        assert_eq!(
            asset_portfolio, outcome.portfolio_ids[1],
            "asset must map to the new holder id"
        );
    }
}
