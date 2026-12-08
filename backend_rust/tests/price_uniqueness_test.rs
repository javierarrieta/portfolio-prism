//! One close per `(asset_id, date)`, enforced by the schema.
//!
//! This file moved here with the price tables. It used to be a test of `historical_prices`,
//! keyed by a symbol string; `0009` dropped that table, `asset_prices` holds the successor
//! key, and `cache_price` is the successor writer — so the subject is the same claim about a
//! different table, and leaving it on the old one would have left the suite testing schema
//! no build produces.
//!
//! Older still: the original test was a migration test. SQLite shipped a
//! `historical_prices` with no primary key and no unique constraint, so `INSERT OR REPLACE`
//! matched on rowid and appended a second row for every fetch, and `init_db` had a dedupe
//! step to clean up the mess before adding the index. Postgres has none of that history —
//! `asset_prices` is created with `PRIMARY KEY (asset_id, date)` in `0008_price_tables.sql`
//! and there is no pre-existing database to repair.
//!
//! What remains worth testing is the part the application depends on: that a duplicate
//! really is rejected rather than that the code is careful, and that the upsert the pricing
//! layer uses is an update and not an insert. The *shape* of the constraint is
//! `scripts/check_migrations.sh`'s job (`want_pk asset_prices`); this file is about behaviour.
//!
//! An asset, and not a bare symbol: `asset_prices.asset_id` is a foreign key, so a close has
//! to name an asset that exists. That rule is the split's whole point — a close belongs to
//! one instrument, not to whatever asked for it first.

mod common;

use backend_rust::db::DbPool;
use chrono::NaiveDate;
use common::{db_with_user, seed_asset, seed_portfolio};

/// An asset to hang closes off, in a portfolio owned by `owner`.
async fn seed_one_asset(pool: &DbPool, owner: i64, symbol: &str) -> i64 {
    let portfolio = seed_portfolio(pool, owner, "uniqueness", "USD").await;
    seed_asset(pool, portfolio, symbol, "An instrument").await
}

/// A close written with the upsert `cache_price` uses, so the second test below is the
/// write path and not a paraphrase of it.
async fn seed_close(pool: &DbPool, asset_id: i64, date: NaiveDate, close: &str) {
    sqlx::query(
        "INSERT INTO asset_prices (asset_id, date, close_price) VALUES ($1, $2, $3)
             ON CONFLICT(asset_id, date) DO UPDATE SET close_price = excluded.close_price",
    )
    .bind(asset_id)
    .bind(date)
    .bind(close)
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn a_duplicate_insert_is_rejected_by_the_schema() {
    let (pool, user) = db_with_user("a_duplicate_insert_is_rejected_by_the_schema").await;
    let asset = seed_one_asset(&pool, user, "AAPL").await;
    seed_close(&pool, asset, common::FULLY_COVERED, "100.0").await;

    let dup = sqlx::query(
        "INSERT INTO asset_prices (asset_id, date, close_price) VALUES ($1, $2, $3)",
    )
    .bind(asset)
    .bind(common::FULLY_COVERED)
    .bind("999.0")
    .execute(&pool)
    .await;
    assert!(
        dup.is_err(),
        "a second close for the same (asset_id, date) must be rejected by the primary key"
    );

    // And the row the first write put there is untouched by the rejected second one.
    let (close,): (String,) =
        sqlx::query_as("SELECT close_price FROM asset_prices WHERE asset_id = $1 AND date = $2")
            .bind(asset)
            .bind(common::FULLY_COVERED)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(close, "100.0");
}

#[tokio::test]
async fn the_upsert_the_pricing_layer_uses_replaces_rather_than_appends() {
    // `seed_close` is the same `ON CONFLICT (asset_id, date) DO UPDATE` `cache_price`
    // writes, so this is the write path and not a paraphrase of it.
    let (pool, user) = db_with_user("the_upsert_the_pricing_layer_uses").await;
    let asset = seed_one_asset(&pool, user, "AAPL").await;
    seed_close(&pool, asset, common::FULLY_COVERED, "100.0").await;
    seed_close(&pool, asset, common::FULLY_COVERED, "101.5").await;

    let (rows, close): (i64, String) =
        sqlx::query_as("SELECT COUNT(*), MAX(close_price) FROM asset_prices WHERE asset_id = $1 AND date = $2")
            .bind(asset)
            .bind(common::FULLY_COVERED)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(rows, 1, "an updated fetch must not leave the old one behind");
    assert_eq!(close, "101.5");
}
