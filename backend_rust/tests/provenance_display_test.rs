mod common;

use backend_rust::db::DbPool;
use chrono::{DateTime, Utc};
use common::{
    build_rocket, db_with_user, seed_asset, seed_asset_currency, seed_daily_prices,
    seed_portfolio, seed_split_sync,
};
use rocket::http::Status;
use rocket::local::asynchronous::Client;
use serde_json::{json, Value};

async fn insert_with_provenance(
    pool: &DbPool,
    asset_id: i64,
    kind: &str,
    quantity: &str,
    price: &str,
    date: &str,
    provenance_portfolio_id: i64,
) -> i64 {
    let date = DateTime::parse_from_rfc3339(date)
        .unwrap()
        .with_timezone(&Utc);
    sqlx::query_scalar(
        "INSERT INTO transactions
             (asset_id, type, quantity, price, fee, date, provenance_portfolio_id)
         VALUES ($1, $2, $3, $4, '0', $5, $6) RETURNING id",
    )
    .bind(asset_id)
    .bind(kind)
    .bind(quantity)
    .bind(price)
    .bind(date)
    .bind(provenance_portfolio_id)
    .fetch_one(pool)
    .await
    .unwrap()
}

fn row<'a>(rows: &'a [Value], kind: &str) -> &'a Value {
    rows.iter()
        .find(|row| row["row_type"] == json!(kind))
        .unwrap_or_else(|| panic!("missing {kind} row: {rows:?}"))
}

fn csv_cells(body: &str) -> (Vec<String>, Vec<Vec<String>>) {
    let body = body.strip_prefix('\u{FEFF}').unwrap_or(body);
    let lines: Vec<&str> = body.trim_end_matches("\r\n").split("\r\n").collect();
    let header = lines[0].split(',').map(str::to_string).collect();
    let rows = lines[1..]
        .iter()
        .map(|line| line.split(',').map(str::to_string).collect())
        .collect();
    (header, rows)
}

fn csv_cell<'a>(header: &[String], row: &'a [String], name: &str) -> &'a str {
    let index = header
        .iter()
        .position(|column| column == name)
        .unwrap_or_else(|| panic!("missing CSV column {name}: {header:?}"));
    &row[index]
}

#[tokio::test]
async fn provenance_flows_through_transaction_pnl_report_and_csv_payloads() {
    let (pool, user) = db_with_user("provenance_display_payloads").await;
    let origin = seed_portfolio(&pool, user, "Origin", "USD").await;
    let current = seed_portfolio(&pool, user, "Current", "USD").await;
    let asset = seed_asset(&pool, current, "VTI", "Vanguard").await;
    seed_split_sync(&pool, asset).await;
    let buy = insert_with_provenance(
        &pool,
        asset,
        "BUY",
        "10",
        "100",
        "2024-01-01T00:00:00Z",
        origin,
    )
    .await;
    let sell = insert_with_provenance(
        &pool,
        asset,
        "SELL",
        "15",
        "130",
        "2024-12-01T00:00:00Z",
        origin,
    )
    .await;
    let client = Client::tracked(build_rocket(pool.clone(), user))
        .await
        .unwrap();

    let transactions: Vec<Value> = client
        .get(format!("/api/portfolios/{current}/transactions"))
        .dispatch()
        .await
        .into_json()
        .await
        .unwrap();
    let transaction = transactions
        .iter()
        .find(|transaction| transaction["id"] == json!(buy))
        .unwrap();
    assert_eq!(transaction["provenance_portfolio_id"], json!(origin));
    assert_eq!(transaction["provenance_portfolio_name"], json!("Origin"));

    let response = client
        .get(format!("/api/transactions/{sell}/pnl?strategy=FIFO"))
        .dispatch()
        .await;
    assert_eq!(response.status(), Status::Ok);
    let pnl: Value = response.into_json().await.unwrap();
    assert_eq!(pnl["sell_provenance_portfolio_id"], json!(origin));
    assert_eq!(pnl["sell_provenance_portfolio_name"], json!("Origin"));
    assert_eq!(pnl["matches"][0]["buy_provenance_portfolio_id"], json!(origin));
    assert_eq!(
        pnl["matches"][0]["buy_provenance_portfolio_name"],
        json!("Origin")
    );

    let query = "from=2024-01-01&to=2024-12-31&kinds=SOLD_LOT,UNMATCHED";
    let report: Value = client
        .get(format!("/api/portfolios/{current}/tax-summary?{query}"))
        .dispatch()
        .await
        .into_json()
        .await
        .unwrap();
    let rows = report["rows"].as_array().unwrap();
    let sold = row(rows, "SOLD_LOT");
    assert_eq!(sold["buy_provenance_portfolio_id"], json!(origin));
    assert_eq!(sold["buy_provenance_portfolio_name"], json!("Origin"));
    assert_eq!(sold["sell_provenance_portfolio_id"], json!(origin));
    assert_eq!(sold["sell_provenance_portfolio_name"], json!("Origin"));
    let unmatched = row(rows, "UNMATCHED");
    assert_eq!(unmatched["sell_provenance_portfolio_id"], json!(origin));
    assert!(unmatched["buy_provenance_portfolio_id"].is_null());
    assert!(unmatched["buy_provenance_portfolio_name"].is_null());

    sqlx::query("UPDATE portfolios SET name = 'Renamed' WHERE id = $1")
        .bind(origin)
        .execute(&pool)
        .await
        .unwrap();
    let renamed: Value = client
        .get(format!("/api/portfolios/{current}/tax-summary?{query}"))
        .dispatch()
        .await
        .into_json()
        .await
        .unwrap();
    assert_eq!(
        row(renamed["rows"].as_array().unwrap(), "SOLD_LOT")
            ["buy_provenance_portfolio_name"],
        json!("Renamed")
    );

    let csv = client
        .get(format!(
            "/api/portfolios/{current}/tax-summary?{query}&format=csv"
        ))
        .dispatch()
        .await
        .into_string()
        .await
        .unwrap();
    let (header, csv_rows) = csv_cells(&csv);
    for column in [
        "sell_provenance_portfolio_id",
        "sell_provenance_portfolio_name",
        "buy_provenance_portfolio_id",
        "buy_provenance_portfolio_name",
    ] {
        assert!(header.iter().any(|header| header == column), "missing {column}");
    }
    let sold_csv = csv_rows
        .iter()
        .find(|cells| csv_cell(&header, cells, "row_type") == "SOLD_LOT")
        .unwrap();
    assert_eq!(
        csv_cell(&header, sold_csv, "sell_provenance_portfolio_id"),
        origin.to_string()
    );
    assert_eq!(
        csv_cell(&header, sold_csv, "buy_provenance_portfolio_name"),
        "Renamed"
    );
    let unmatched_csv = csv_rows
        .iter()
        .find(|cells| csv_cell(&header, cells, "row_type") == "UNMATCHED")
        .unwrap();
    assert_eq!(
        csv_cell(&header, unmatched_csv, "sell_provenance_portfolio_name"),
        "Renamed"
    );
    assert_eq!(
        csv_cell(&header, unmatched_csv, "buy_provenance_portfolio_id"),
        ""
    );
    assert_eq!(
        csv_cell(&header, unmatched_csv, "buy_provenance_portfolio_name"),
        ""
    );
}

#[tokio::test]
async fn open_lots_carry_buy_provenance_and_portfolios_expose_base_currency() {
    let (pool, user) = db_with_user("provenance_open_lot_base_currency").await;
    let origin = seed_portfolio(&pool, user, "Origin", "USD").await;
    let current = seed_portfolio(&pool, user, "Current", "USD").await;
    sqlx::query("UPDATE portfolios SET base_currency = 'EUR' WHERE id = $1")
        .bind(current)
        .execute(&pool)
        .await
        .unwrap();
    let asset = seed_asset_currency(&pool, current, "VTI", "Vanguard", "EUR").await;
    seed_split_sync(&pool, asset).await;
    seed_daily_prices(&pool, asset, "2024-01-01", "2024-12-31", "110").await;
    let buy = insert_with_provenance(
        &pool,
        asset,
        "BUY",
        "10",
        "100",
        "2024-01-01T00:00:00Z",
        origin,
    )
    .await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let portfolio: Value = client
        .get(format!("/api/portfolios/{current}"))
        .dispatch()
        .await
        .into_json()
        .await
        .unwrap();
    assert_eq!(portfolio["base_currency"], json!("EUR"));

    let report: Value = client
        .get(format!(
            "/api/portfolios/{current}/tax-summary?from=2024-01-01&to=2024-12-31&kinds=OPEN_LOT"
        ))
        .dispatch()
        .await
        .into_json()
        .await
        .unwrap();
    let open = row(report["rows"].as_array().unwrap(), "OPEN_LOT");
    assert_eq!(open["buy_transaction_id"], json!(buy));
    assert_eq!(open["buy_provenance_portfolio_id"], json!(origin));
    assert_eq!(open["buy_provenance_portfolio_name"], json!("Origin"));
    assert!(open["sell_provenance_portfolio_id"].is_null());
    assert!(open["sell_provenance_portfolio_name"].is_null());
}
