//! Prove the shipped provenance migration against a database stopped at 0009.
//!
//! The normal test harness applies every migration before a test body, so it cannot
//! observe the backfill or the transition from nullable to mandatory provenance.

#[path = "../src/test_db.rs"]
mod test_db;

use sqlx::postgres::PgConnection;
use sqlx::Connection;
use test_db::{database_name, database_url};

const PRE_0010: &[&str] = &[
    include_str!("../migrations/0001_init.sql"),
    include_str!("../migrations/0002_transaction_type_check.sql"),
    include_str!("../migrations/0003_api_token.sql"),
    include_str!("../migrations/0004_agent_staged_batch.sql"),
    include_str!("../migrations/0005_split_index_case_insensitive.sql"),
    include_str!("../migrations/0006_asset_symbol_unique.sql"),
    include_str!("../migrations/0007_asset_identity.sql"),
    include_str!("../migrations/0008_price_tables.sql"),
    include_str!("../migrations/0009_drop_historical_prices.sql"),
];
const MIG_0010: &str = include_str!("../migrations/0010_transaction_provenance.sql");

async fn db_at_0009(tag: &str) -> (String, PgConnection) {
    let base = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let name = database_name(tag);
    let url = database_url(&base, &name);
    let mut admin = PgConnection::connect(&base).await.unwrap();
    sqlx::raw_sql(&format!("DROP DATABASE IF EXISTS {name}"))
        .execute(&mut admin)
        .await
        .unwrap();
    sqlx::raw_sql(&format!("CREATE DATABASE {name}"))
        .execute(&mut admin)
        .await
        .unwrap();
    drop(admin);
    let mut conn = PgConnection::connect(&url).await.unwrap();
    for sql in PRE_0010 {
        sqlx::raw_sql(sql).execute(&mut conn).await.unwrap();
    }
    (name, conn)
}

#[tokio::test]
async fn backfill_uses_the_assets_current_portfolio() {
    let (name, mut conn) = db_at_0009("prov_backfill").await;
    sqlx::raw_sql(
        "INSERT INTO users (issuer, subj, is_active, token_version, created_at)
         VALUES ('iss', 'sub', true, 0, now());
         INSERT INTO portfolios (owner_id, name, currency, base_currency)
         VALUES (1, 'Origin', 'USD', 'USD');
         INSERT INTO assets (portfolio_id, symbol, name, asset_type, currency)
         VALUES (1, 'VTI', 'Vanguard', 'STOCK', 'USD');
         INSERT INTO transactions (asset_id, type, quantity, price, fee, date)
         VALUES (1, 'BUY', '1', '100', '0', '2024-01-01T00:00:00Z');",
    )
    .execute(&mut conn)
    .await
    .unwrap();

    sqlx::raw_sql(MIG_0010).execute(&mut conn).await.unwrap();
    let (prov, stored_name): (i64, String) = sqlx::query_as(
        "SELECT t.provenance_portfolio_id, p.name
         FROM transactions t JOIN portfolios p ON p.id = t.provenance_portfolio_id",
    )
    .fetch_one(&mut conn)
    .await
    .unwrap();
    assert_eq!((prov, stored_name.as_str()), (1, "Origin"));

    // NOT NULL is enforced after backfill.
    assert!(sqlx::query(
        "INSERT INTO transactions (asset_id, type, quantity, price, fee, date, provenance_portfolio_id)
         VALUES (1, 'BUY', '1', '100', '0', '2024-01-02T00:00:00Z', NULL)"
    )
    .execute(&mut conn)
    .await
    .is_err());

    // Provenance is set once at insert: rewriting it is refused by the trigger.
    assert!(sqlx::query("UPDATE transactions SET provenance_portfolio_id = 2")
        .execute(&mut conn)
        .await
        .is_err());

    // An unrelated empty portfolio cannot be deleted while it is a provenance target.
    sqlx::raw_sql(
        "INSERT INTO portfolios (owner_id, name, currency, base_currency)
         VALUES (1, 'Referenced', 'USD', 'USD');
         INSERT INTO transactions (asset_id, type, quantity, price, fee, date, provenance_portfolio_id)
         VALUES (1, 'BUY', '1', '100', '0', '2024-01-03T00:00:00Z', 2);",
    )
    .execute(&mut conn)
    .await
    .unwrap();
    let err = sqlx::query("DELETE FROM portfolios WHERE id = 2")
        .execute(&mut conn)
        .await
        .unwrap_err();
    let (code, constraint) = match &err {
        sqlx::Error::Database(db) => (
            db.code().map(|c| c.to_string()),
            db.constraint().map(|c| c.to_string()),
        ),
        _ => (None, None),
    };
    assert_eq!(code.as_deref(), Some("23001"), "{err}");
    assert_eq!(
        constraint.as_deref(),
        Some("transactions_provenance_portfolio_id_fkey"),
        "{err}"
    );
    conn.close().await.unwrap();
    let _ = name; // db_at_0009 drops IF EXISTS on the next run; each tag is per-test.
}
