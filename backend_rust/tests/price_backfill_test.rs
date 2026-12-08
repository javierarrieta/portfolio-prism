//! `0008`'s backfill: what it copies, what it drops, and what it refuses.
//!
//! One claim per test. The rule both halves share is "one distinct close per key, or a
//! raise", so most of these are that rule seen from a different side:
//! - a symbol two assets share fans out into one row per asset, not one row per spelling;
//! - a label close and a provider-symbol close that disagree on a date abort the migration,
//!   and the error names the asset, the date and both values;
//! - two case variants of one spelling that disagree abort too — same rule, and the one a
//!   label-vs-provider comparison cannot see;
//! - two case variants of one spelling that agree collapse to one row;
//! - a provider symbol is a claim on its own, with no label row behind it;
//! - one asset's label may be another asset's provider symbol, and both get a copy;
//! - a symbol no asset claims is dropped silently — a deleted asset's prices are
//!   legitimately orphaned, and raising on them would block every database where anything
//!   was ever deleted;
//! - an FX-shaped symbol becomes an `fx_rates` row spelled in currency codes;
//! - two case variants of one pair that disagree abort too, for the same reason;
//! - two case variants of one pair that agree collapse to one row;
//! - an asset labelled like a pair lands in both tables, because the two keys cannot see
//!   each other.
//!
//! Driven the way `tests/migration_type_check_test.rs` drives `0002`, for the same reason:
//! `test_db::test_pool` runs the embedded `sqlx::migrate!` before the test body, so `0008`
//! would already have applied against an *empty* book and there would be no way to seed the
//! rows the backfill exists to copy. This file creates its own database, applies `0001`
//! through `0007` from disk, seeds, and then applies `0008` from disk — the same bytes the
//! migrator runs.
//!
//! One claim is deliberately absent from this file: that `historical_prices` still exists
//! afterwards. It is asserted inside the fan-out test instead, because it is not a separate
//! behaviour of the backfill — it is the shape of this commit, which `0009` undoes.

use sqlx::postgres::PgConnection;
use sqlx::Connection;

// Included the way `tests/common/mod.rs` and `tests/migration_type_check_test.rs` include
// it: `src/test_db.rs` is compiled into the lib only under `cfg(test)`, so the integration
// binary pulls the same file in by path rather than reaching for a private module. One
// implementation of "a database this test owns alone" and one way to name it.
#[path = "../src/test_db.rs"]
mod test_db;

use test_db::{database_name, database_url};

const MIGRATIONS_0001_TO_0007: &[(&str, &str)] = &[
    ("0001_init.sql", include_str!("../migrations/0001_init.sql")),
    (
        "0002_transaction_type_check.sql",
        include_str!("../migrations/0002_transaction_type_check.sql"),
    ),
    (
        "0003_api_token.sql",
        include_str!("../migrations/0003_api_token.sql"),
    ),
    (
        "0004_agent_staged_batch.sql",
        include_str!("../migrations/0004_agent_staged_batch.sql"),
    ),
    (
        "0005_split_index_case_insensitive.sql",
        include_str!("../migrations/0005_split_index_case_insensitive.sql"),
    ),
    (
        "0006_asset_symbol_unique.sql",
        include_str!("../migrations/0006_asset_symbol_unique.sql"),
    ),
    (
        "0007_asset_identity.sql",
        include_str!("../migrations/0007_asset_identity.sql"),
    ),
];

const MIG_0008: &str = include_str!("../migrations/0008_price_tables.sql");

/// A freshly created, completely empty database — no migrations at all.
///
/// Deliberately not `test_db::test_pool`: that one hands back a *migrated* database, which
/// would apply `0008` before any seed row existed.
async fn empty_db(tag: &str) -> (String, PgConnection) {
    let base = std::env::var("DATABASE_URL")
        .expect("DATABASE_URL must be set; these tests run real migrations on real databases");
    let name = database_name(&format!("pricebackfill_{tag}"));
    let url = database_url(&base, &name);

    let mut admin = PgConnection::connect(&base)
        .await
        .unwrap_or_else(|e| panic!("could not reach {base}: {e}"));
    // `IF EXISTS` because a previous run that panicked mid-test leaves the name behind, and
    // `database_name` is deterministic per caller.
    sqlx::raw_sql(&format!("DROP DATABASE IF EXISTS {name}"))
        .execute(&mut admin)
        .await
        .unwrap_or_else(|e| panic!("could not clear stale {name}: {e}"));
    sqlx::raw_sql(&format!("CREATE DATABASE {name}"))
        .execute(&mut admin)
        .await
        .unwrap_or_else(|e| panic!("could not create {name}: {e}"));
    drop(admin);

    let conn = PgConnection::connect(&url)
        .await
        .unwrap_or_else(|e| panic!("could not connect to fresh {name}: {e}"));
    (name, conn)
}

/// The database as it is at `0007`, which is what the deploy carrying `0008` migrates.
///
/// The migrations are applied one file at a time rather than through `sqlx::migrate!` so the
/// failure of one names the file, the same way the migrator does.
async fn db_at_0007(tag: &str) -> (String, PgConnection) {
    let (name, mut conn) = empty_db(tag).await;
    for (file, sql) in MIGRATIONS_0001_TO_0007 {
        sqlx::raw_sql(sql)
            .execute(&mut conn)
            .await
            .unwrap_or_else(|e| panic!("{file} must apply to an empty database: {e}"));
    }
    (name, conn)
}

async fn apply_0008(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(MIG_0008)
        .execute(&mut *conn)
        .await
        .map(|_| ())
}

async fn seed_user(conn: &mut PgConnection) -> i64 {
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO users (issuer, subj, is_active, token_version, created_at) \
         VALUES ('iss', 'sub', true, 0, now()) RETURNING id",
    )
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    id
}

async fn seed_portfolio(conn: &mut PgConnection, owner: i64, name: &str) -> i64 {
    // Runtime-bound rather than the macro for the same reason as everything else here: the
    // database is deliberately not the one the compile-time cache was prepared against.
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO portfolios (owner_id, name, currency, base_currency) \
         VALUES ($1, $2, 'USD', 'USD') RETURNING id",
    )
    .bind(owner)
    .bind(name)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    id
}

async fn seed_asset(conn: &mut PgConnection, portfolio: i64, symbol: &str) -> i64 {
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO assets (portfolio_id, symbol, name, asset_type, currency) \
         VALUES ($1, $2, 'An instrument', 'STOCK', 'USD') RETURNING id",
    )
    .bind(portfolio)
    .bind(symbol)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    id
}

async fn seed_identity(conn: &mut PgConnection, asset: i64, provider_symbol: &str) {
    sqlx::query(
        "INSERT INTO asset_pricing_identity (asset_id, provider, provider_symbol, source) \
         VALUES ($1, 'yahoo', $2, 'isin+venue')",
    )
    .bind(asset)
    .bind(provider_symbol)
    .execute(&mut *conn)
    .await
    .unwrap();
}

async fn seed_price(conn: &mut PgConnection, symbol: &str, date: &str, close: &str) {
    sqlx::query("INSERT INTO historical_prices (symbol, date, close_price) VALUES ($1, $2::date, $3)")
        .bind(symbol)
        .bind(date)
        .bind(close)
        .execute(&mut *conn)
        .await
        .unwrap();
}

async fn asset_prices(conn: &mut PgConnection) -> Vec<(i64, String, String)> {
    sqlx::query_as("SELECT asset_id, date::text, close_price FROM asset_prices ORDER BY asset_id, date")
        .fetch_all(&mut *conn)
        .await
        .unwrap()
}

async fn fx_rates(conn: &mut PgConnection) -> Vec<(String, String, String, String)> {
    sqlx::query_as(
        "SELECT currency_from, currency_to, date::text, close_price \
         FROM fx_rates ORDER BY date",
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap()
}

async fn table_exists(conn: &mut PgConnection, table: &str) -> bool {
    let (n,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM information_schema.tables \
         WHERE table_schema = 'public' AND table_name = $1",
    )
    .bind(table)
    .fetch_one(&mut *conn)
    .await
    .unwrap();
    n == 1
}

#[tokio::test]
async fn one_symbol_under_two_assets_fans_out_to_one_row_per_asset() {
    let (name, mut conn) = db_at_0007("fanout").await;
    let user = seed_user(&mut conn).await;
    let first = seed_portfolio(&mut conn, user, "first").await;
    let second = seed_portfolio(&mut conn, user, "second").await;
    let one = seed_asset(&mut conn, first, "SWDA").await;
    let two = seed_asset(&mut conn, second, "SWDA").await;
    seed_price(&mut conn, "SWDA", "2024-01-02", "100").await;
    seed_price(&mut conn, "SWDA", "2024-01-03", "101").await;

    apply_0008(&mut conn)
        .await
        .expect("nothing in this book disagrees, so 0008 must apply");

    // The point of the split: the row is keyed by the asset, so one symbol shared by two
    // assets in two portfolios becomes two histories rather than one shared one.
    let expected = vec![
        (one, "2024-01-02".to_string(), "100".to_string()),
        (one, "2024-01-03".to_string(), "101".to_string()),
        (two, "2024-01-02".to_string(), "100".to_string()),
        (two, "2024-01-03".to_string(), "101".to_string()),
    ];
    assert_eq!(asset_prices(&mut conn).await, expected);

    // And this commit does not drop the old table: it is still authoritative until `0009`.
    // The rows are copied, not moved.
    assert!(
        table_exists(&mut conn, "historical_prices").await,
        "0008 must leave historical_prices in place; 0009 is the file that drops it"
    );
    let (old,): (i64,) = sqlx::query_as("SELECT count(*) FROM historical_prices")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(old, 2, "the backfill copies rows; it must not move them");

    drop(conn);
    cleanup(&name).await;
}

#[tokio::test]
async fn the_drop_takes_only_the_old_table_and_keeps_what_the_backfill_wrote() {
    // `0009` is the irreversible statement in this body of work, and until this test it was
    // only ever exercised against empty databases by `test_db`. A drop that also took the new
    // rows would be a total loss of price history reported as a clean migration.
    let (name, mut conn) = db_at_0007("drop").await;
    let user = seed_user(&mut conn).await;
    let portfolio = seed_portfolio(&mut conn, user, "book").await;
    let _asset = seed_asset(&mut conn, portfolio, "SWDA").await;
    seed_price(&mut conn, "SWDA", "2024-01-02", "100").await;
    seed_price(&mut conn, "SWDA", "2024-01-03", "101").await;
    seed_price(&mut conn, "EURUSD=X", "2024-01-02", "1.0950").await;

    apply_0008(&mut conn).await.expect("this book has no disagreement");
    let before = asset_prices(&mut conn).await;
    let (fx_before,): (i64,) = sqlx::query_as("SELECT count(*) FROM fx_rates")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!((before.len(), fx_before), (2, 1));

    sqlx::raw_sql(include_str!("../migrations/0009_drop_historical_prices.sql"))
        .execute(&mut conn)
        .await
        .expect("0009 applies to a database 0008 completed");

    assert!(
        !table_exists(&mut conn, "historical_prices").await,
        "0009 is the file that drops it"
    );
    assert_eq!(
        asset_prices(&mut conn).await,
        before,
        "the backfilled closes are the point of the migration and must survive it"
    );
    let (fx_after,): (i64,) = sqlx::query_as("SELECT count(*) FROM fx_rates")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(fx_after, 1, "and so are the pair rates");

    drop(conn);
    cleanup(&name).await;
}

#[tokio::test]
async fn a_label_and_a_provider_spelling_that_disagree_refuse_the_migration() {
    // The whole reason this migration raises instead of choosing. `SWDA` and `SWDA.DE` are
    // the same instrument to a human and two different closes to the database, and picking
    // one silently would put the losing number on a tax statement with nothing to show it
    // happened.
    let (name, mut conn) = db_at_0007("disagree").await;
    let user = seed_user(&mut conn).await;
    let pid = seed_portfolio(&mut conn, user, "book").await;
    let asset = seed_asset(&mut conn, pid, "SWDA").await;
    seed_identity(&mut conn, asset, "SWDA.DE").await;
    seed_price(&mut conn, "SWDA", "2024-01-02", "100").await;
    seed_price(&mut conn, "SWDA.DE", "2024-01-02", "120").await;

    let err = apply_0008(&mut conn)
        .await
        .expect_err("two closes for one asset on one date must refuse the migration");
    let msg = err.to_string();
    // The id has to be named as the id: `"1"` alone is satisfied by `'100'` in the same
    // message, which is not an assertion at all.
    let named = format!("asset {asset} (");
    assert!(
        msg.contains(&named),
        "the error has to name the asset id at the head of the message; got: {msg}"
    );
    for needle in ["SWDA", "100", "120", "2024-01-02"] {
        assert!(
            msg.contains(needle),
            "the error has to name {needle:?} or the operator cannot find the row; got: {msg}"
        );
    }

    // The abort is a rollback, not a half-migration: `sqlx::migrate!` would otherwise record
    // the version as applied against a schema that only partly exists.
    for table in ["asset_prices", "fx_rates"] {
        assert!(
            !table_exists(&mut conn, table).await,
            "{table} must not survive an aborted migration"
        );
    }
    let (old,): (i64,) = sqlx::query_as("SELECT count(*) FROM historical_prices")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(old, 2, "the refused rows are still there, unchanged");

    drop(conn);
    cleanup(&name).await;
}

#[tokio::test]
async fn case_variants_of_one_spelling_that_disagree_refuse_the_migration() {
    // No provider symbol here: both rows are the *same* spelling differing only in case, so
    // a label-against-provider comparison would see one row and pick it by row order — the
    // same silent choice as the test above, in a dress it cannot see. The rule is "one
    // distinct close per asset-date, whatever spelling reached it", so this refuses too.
    let (name, mut conn) = db_at_0007("case_disagree").await;
    let user = seed_user(&mut conn).await;
    let pid = seed_portfolio(&mut conn, user, "book").await;
    let asset = seed_asset(&mut conn, pid, "SWDA").await;
    seed_price(&mut conn, "SWDA", "2024-01-02", "100").await;
    seed_price(&mut conn, "swda", "2024-01-02", "120").await;

    let err = apply_0008(&mut conn)
        .await
        .expect_err("two closes for one asset on one date must refuse, however they are spelled");
    let msg = err.to_string();
    let named = format!("asset {asset} (");
    assert!(
        msg.contains(&named),
        "the error has to name the asset id at the head of the message; got: {msg}"
    );
    for needle in ["SWDA", "100", "120", "2024-01-02"] {
        assert!(
            msg.contains(needle),
            "the error has to name {needle:?} or the operator cannot find the row; got: {msg}"
        );
    }

    drop(conn);
    cleanup(&name).await;
}

#[tokio::test]
async fn case_variants_of_one_spelling_that_agree_become_one_row() {
    let (name, mut conn) = db_at_0007("case_agree").await;
    let user = seed_user(&mut conn).await;
    let pid = seed_portfolio(&mut conn, user, "book").await;
    let asset = seed_asset(&mut conn, pid, "SWDA").await;
    seed_price(&mut conn, "SWDA", "2024-01-02", "100").await;
    seed_price(&mut conn, "swda", "2024-01-02", "100").await;

    apply_0008(&mut conn)
        .await
        .expect("one value under two spellings is not a choice");

    assert_eq!(
        asset_prices(&mut conn).await,
        vec![(asset, "2024-01-02".to_string(), "100".to_string())],
        "two spellings of one value collapse to one row, not two"
    );

    drop(conn);
    cleanup(&name).await;
}

#[tokio::test]
async fn a_formatting_difference_is_one_number_and_the_provider_text_survives() {
    // The rule is about the price, not the string. `close_price` is TEXT and nothing
    // normalised it on the way in, so `100` and `100.0` are one close written by two writers
    // — refusing on that would stop a deploy over a difference nobody can see on a report.
    // What has to be stored is decided by D3: the provider spelling's text, which is also
    // what a fresh fetch would have written.
    let (name, mut conn) = db_at_0007("format_agree").await;
    let user = seed_user(&mut conn).await;
    let pid = seed_portfolio(&mut conn, user, "book").await;
    let asset = seed_asset(&mut conn, pid, "SWDA").await;
    seed_identity(&mut conn, asset, "SWDA.DE").await;
    seed_price(&mut conn, "SWDA", "2024-01-02", "100").await;
    seed_price(&mut conn, "SWDA.DE", "2024-01-02", "100.0").await;

    apply_0008(&mut conn)
        .await
        .expect("two texts of one number are not a disagreement, and must not refuse");

    assert_eq!(
        asset_prices(&mut conn).await,
        vec![(asset, "2024-01-02".to_string(), "100.0".to_string())],
        "one row, carrying the provider spelling's text"
    );

    drop(conn);
    cleanup(&name).await;
}

#[tokio::test]
async fn fx_spellings_that_agree_as_numbers_become_one_row() {
    // The same rule on the half with no label and no provider symbol: `EURUSD=X` and
    // `eurusd=x` are one pair, and `1.10` against `1.100` is one rate.
    let (name, mut conn) = db_at_0007("fx_format_agree").await;
    seed_price(&mut conn, "EURUSD=X", "2024-01-02", "1.10").await;
    seed_price(&mut conn, "eurusd=x", "2024-01-02", "1.100").await;

    apply_0008(&mut conn)
        .await
        .expect("two texts of one rate are not a disagreement, and must not refuse");

    assert_eq!(
        fx_rates(&mut conn).await,
        vec![(
            "EUR".to_string(),
            "USD".to_string(),
            "2024-01-02".to_string(),
            "1.10".to_string()
        )],
        "one pair row, and the guard after the insert must not call it stranded"
    );

    drop(conn);
    cleanup(&name).await;
}

#[tokio::test]
async fn a_close_that_is_not_a_number_refuses_on_any_difference() {
    // The exception, and it stays strict. A close that will not parse cannot be compared to
    // anything, and a migration that guesses when it cannot compare is the one this file
    // exists to refuse — so an unparseable value falls the group back to textual comparison.
    let (name, mut conn) = db_at_0007("unparseable").await;
    let user = seed_user(&mut conn).await;
    let pid = seed_portfolio(&mut conn, user, "book").await;
    let _asset = seed_asset(&mut conn, pid, "SWDA").await;
    seed_price(&mut conn, "SWDA", "2024-01-02", "100").await;
    seed_price(&mut conn, "swda", "2024-01-02", "n/a").await;

    let err = apply_0008(&mut conn)
        .await
        .expect_err("a close that is not a number cannot be shown to equal another one");
    assert!(
        err.to_string().contains("n/a"),
        "the error has to print the unparseable value or the operator cannot find it; got: {err}"
    );

    drop(conn);
    cleanup(&name).await;
}

#[tokio::test]
async fn two_identical_unparseable_closes_are_not_a_difference() {
    // The other half of the fallback: unparseable is not the same as conflicting. Two rows
    // saying `n/a` say one thing, and the migration writes it rather than refusing.
    let (name, mut conn) = db_at_0007("unparseable_agree").await;
    let user = seed_user(&mut conn).await;
    let pid = seed_portfolio(&mut conn, user, "book").await;
    let asset = seed_asset(&mut conn, pid, "SWDA").await;
    seed_price(&mut conn, "SWDA", "2024-01-02", "n/a").await;
    seed_price(&mut conn, "swda", "2024-01-02", "n/a").await;

    apply_0008(&mut conn)
        .await
        .expect("two identical closes are one value, parseable or not");

    assert_eq!(
        asset_prices(&mut conn).await,
        vec![(asset, "2024-01-02".to_string(), "n/a".to_string())]
    );

    drop(conn);
    cleanup(&name).await;
}

#[tokio::test]
async fn a_provider_symbol_alone_claims_its_rows_without_a_label_row() {
    // The provider spelling is the one every new write uses, so an asset that has one and
    // no rows under its label must still get its history. Before the split this was the
    // shape that produced two histories; here it is the only claim, and it has to be
    // enough on its own — the label row need never have existed.
    let (name, mut conn) = db_at_0007("provider_only").await;
    let user = seed_user(&mut conn).await;
    let pid = seed_portfolio(&mut conn, user, "book").await;
    let asset = seed_asset(&mut conn, pid, "SWDA").await;
    seed_identity(&mut conn, asset, "SWDA.DE").await;
    seed_price(&mut conn, "SWDA.DE", "2024-01-02", "101").await;

    apply_0008(&mut conn)
        .await
        .expect("a provider spelling is a claim, whether or not a label row exists");

    assert_eq!(
        asset_prices(&mut conn).await,
        vec![(asset, "2024-01-02".to_string(), "101".to_string())],
        "the provider spelling carries the history when the label carries none"
    );

    drop(conn);
    cleanup(&name).await;
}

#[tokio::test]
async fn one_assets_label_can_be_another_assets_provider_symbol() {
    // Claims belong to an asset, not to a symbol. If one asset resolved to the symbol
    // another is labelled with, both claim the row and both get a copy of it — the copy is
    // keyed by the asset, so there is nothing for the fan-out to collide on.
    let (name, mut conn) = db_at_0007("shared_claim").await;
    let user = seed_user(&mut conn).await;
    let pid = seed_portfolio(&mut conn, user, "book").await;
    let by_label = seed_asset(&mut conn, pid, "SWDA").await;
    let by_provider = seed_asset(&mut conn, pid, "ISHARES").await;
    seed_identity(&mut conn, by_provider, "SWDA").await;
    seed_price(&mut conn, "SWDA", "2024-01-02", "100").await;

    apply_0008(&mut conn)
        .await
        .expect("two assets claiming one row is fan-out, not a disagreement");

    assert_eq!(
        asset_prices(&mut conn).await,
        vec![
            (by_label, "2024-01-02".to_string(), "100".to_string()),
            (by_provider, "2024-01-02".to_string(), "100".to_string()),
        ],
        "one row claimed by two assets is copied to both, once each"
    );

    drop(conn);
    cleanup(&name).await;
}

#[tokio::test]
async fn a_symbol_no_asset_claims_is_dropped_without_refusing() {
    let (name, mut conn) = db_at_0007("orphan").await;
    let user = seed_user(&mut conn).await;
    let pid = seed_portfolio(&mut conn, user, "book").await;
    let asset = seed_asset(&mut conn, pid, "SWDA").await;
    seed_price(&mut conn, "SWDA", "2024-01-02", "100").await;
    seed_price(&mut conn, "GONE", "2024-01-02", "7").await;

    apply_0008(&mut conn)
        .await
        .expect("an orphan is a deleted asset's history, not a reason to refuse");

    assert_eq!(
        asset_prices(&mut conn).await,
        vec![(asset, "2024-01-02".to_string(), "100".to_string())],
        "only the claimed symbol lands; the orphan produces no row"
    );

    // Still in the old table, because `0008` copies rather than deletes. `0009` takes the
    // whole table, orphan included.
    let (old,): (i64,) = sqlx::query_as("SELECT count(*) FROM historical_prices")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(old, 2);

    drop(conn);
    cleanup(&name).await;
}

#[tokio::test]
async fn an_fx_shaped_symbol_becomes_a_pair_row_in_currency_codes() {
    let (name, mut conn) = db_at_0007("fx").await;
    seed_price(&mut conn, "EURUSD=X", "2024-01-02", "1.0900").await;
    // The predicate is on `upper(symbol)`, so a lower-case spelling of the same pair is the
    // same row and its codes are upper-cased into the key. Pinned because it is the reason
    // the backfill does not lower-case anything. Different dates, so the two spellings do
    // not compete for one key — that is the test after this one.
    seed_price(&mut conn, "eurusd=x", "2024-01-03", "1.1000").await;

    apply_0008(&mut conn)
        .await
        .expect("an FX-shaped symbol needs no asset and must not refuse");

    assert_eq!(
        fx_rates(&mut conn).await,
        vec![
            (
                "EUR".to_string(),
                "USD".to_string(),
                "2024-01-02".to_string(),
                "1.0900".to_string()
            ),
            (
                "EUR".to_string(),
                "USD".to_string(),
                "2024-01-03".to_string(),
                "1.1000".to_string()
            ),
        ]
    );

    drop(conn);
    cleanup(&name).await;
}

#[tokio::test]
async fn case_variants_of_one_pair_that_agree_become_one_row() {
    let (name, mut conn) = db_at_0007("fx_agree").await;
    seed_price(&mut conn, "EURUSD=X", "2024-01-02", "1.0900").await;
    seed_price(&mut conn, "eurusd=x", "2024-01-02", "1.0900").await;

    apply_0008(&mut conn)
        .await
        .expect("one value under two spellings is not a choice");

    assert_eq!(
        fx_rates(&mut conn).await,
        vec![(
            "EUR".to_string(),
            "USD".to_string(),
            "2024-01-02".to_string(),
            "1.0900".to_string()
        )],
        "two spellings of one pair-date value collapse to one row, not two"
    );

    drop(conn);
    cleanup(&name).await;
}

#[tokio::test]
async fn case_variants_of_one_pair_that_disagree_refuse_the_migration() {
    // The asset half's rule, applied to the pair half. Both rows reach
    // fx_rates('EUR','USD',date), so `INSERT ... ON CONFLICT DO NOTHING` without a check
    // keeps whichever the scan reached first — and the existence guard cannot see it,
    // because a counterpart always exists: it is the other spelling's row.
    let (name, mut conn) = db_at_0007("fx_disagree").await;
    seed_price(&mut conn, "EURUSD=X", "2024-01-02", "1.0900").await;
    seed_price(&mut conn, "eurusd=x", "2024-01-02", "1.1000").await;

    let err = apply_0008(&mut conn)
        .await
        .expect_err("two closes for one pair on one date must refuse, however they are spelled");
    let msg = err.to_string();
    for needle in ["EUR/USD", "1.0900", "1.1000", "2024-01-02"] {
        assert!(
            msg.contains(needle),
            "the error has to name {needle:?} or the operator cannot tell which pair is at odds; \
             got: {msg}"
        );
    }

    for table in ["asset_prices", "fx_rates"] {
        assert!(
            !table_exists(&mut conn, table).await,
            "{table} must not survive an aborted migration"
        );
    }

    drop(conn);
    cleanup(&name).await;
}

#[tokio::test]
async fn an_asset_labelled_like_a_pair_lands_in_both_tables() {
    // The fact behind dropping "a pair is not an asset, nothing may land in asset_prices":
    // it is true on a database with no such asset and false on one where an asset is
    // labelled `EURUSD=X`. The two tables are keyed differently — fx_rates by the pair,
    // asset_prices by the asset — and neither key can see the other, so the same row is
    // legitimately copied to both.
    let (name, mut conn) = db_at_0007("pair_asset").await;
    let user = seed_user(&mut conn).await;
    let pid = seed_portfolio(&mut conn, user, "book").await;
    let asset = seed_asset(&mut conn, pid, "EURUSD=X").await;
    seed_price(&mut conn, "EURUSD=X", "2024-01-02", "1.0900").await;

    apply_0008(&mut conn)
        .await
        .expect("a pair-shaped label is both a pair and an asset");

    assert_eq!(
        asset_prices(&mut conn).await,
        vec![(asset, "2024-01-02".to_string(), "1.0900".to_string())],
        "the asset's claim reaches the row"
    );
    assert_eq!(
        fx_rates(&mut conn).await,
        vec![(
            "EUR".to_string(),
            "USD".to_string(),
            "2024-01-02".to_string(),
            "1.0900".to_string()
        )],
        "and the pair mapping reaches it too"
    );

    drop(conn);
    cleanup(&name).await;
}

async fn cleanup(name: &str) {
    let base = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let mut admin = PgConnection::connect(&base).await.expect("admin");
    // `WITH (FORCE)` because a connection may linger after a panic, and a leaked database is
    // exactly what the reaper in `test_db` exists to sweep; being tidy here keeps it quiet.
    let _ = sqlx::raw_sql(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
        .execute(&mut admin)
        .await;
}
