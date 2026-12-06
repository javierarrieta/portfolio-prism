//! The write seam: one insert path, callable inside a caller's transaction.
//!
//! `services::assets::insert` and `services::transactions::insert` exist because the
//! staged-import apply path has to write a batch as **one** unit — an asset and the
//! transactions that reference it, or nothing. Before them, the only insert code was
//! inline in the Rocket handlers, which could only ever write through the pool.
//!
//! So the property worth pinning here is not that the inserts work — the endpoint
//! tests already cover that — but that they compose into a transaction the caller
//! controls. A future change that quietly reaches for `pool` inside a service
//! function instead of the connection it was handed would break the batch guarantee
//! while leaving every endpoint test green. These tests fail if that happens.
//!
//! The normalization checks (the uppercase symbol, the `SPLIT` zero rule, the date range) moved
//! into the services from the handlers; the last two tests pin them at their new home
//! so the move cannot silently drop one.

mod common;

use chrono::{TimeZone, Utc};
use rocket::http::{ContentType, Status};
use rocket::local::asynchronous::Client;
use rust_decimal::Decimal;
use sqlx::Acquire;

use backend_rust::models::TxType;
use backend_rust::schemas::{AssetCreate, TransactionCreate};
use backend_rust::services::assets;
use backend_rust::services::error::WriteError;
use backend_rust::services::identity::{Candidate, FakeResolver, ResolveOutcome};
use backend_rust::services::transactions;

use common::{build_rocket_with_identity, db_with_user, seed_portfolio};

fn asset_create(symbol: &str) -> AssetCreate {
    AssetCreate {
        symbol: symbol.to_string(),
        name: format!("{symbol} Inc"),
        asset_type: "stock".to_string(),
        sector: None,
        currency: "USD".to_string(),
        isin: String::new(),
        exchange: String::new(),
    }
}

fn create_with(symbol: &str, isin: Option<&str>, exchange: Option<&str>) -> AssetCreate {
    AssetCreate {
        symbol: symbol.to_string(),
        name: symbol.to_string(),
        asset_type: "STOCK".to_string(),
        sector: None,
        currency: "EUR".to_string(),
        isin: isin.unwrap_or("").to_string(),
        exchange: exchange.unwrap_or("").to_string(),
    }
}

fn txn_create(kind: TxType, quantity: &str, price: &str) -> TransactionCreate {
    TransactionCreate {
        r#type: kind,
        quantity: quantity.parse::<Decimal>().unwrap(),
        price: price.parse::<Decimal>().unwrap(),
        fee: Decimal::ZERO,
        date: Utc.with_ymd_and_hms(2024, 6, 15, 12, 0, 0).unwrap(),
    }
}

async fn counts(pool: &sqlx::PgPool) -> (i64, i64) {
    let assets: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM assets")
            .fetch_one(pool)
            .await
            .unwrap();
    let txns: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM transactions")
            .fetch_one(pool)
            .await
            .unwrap();
    (assets.0, txns.0)
}

/// The point of the whole seam: two writes, one transaction, rolled back, and the
/// database is exactly as it was. If a service ever writes outside the connection it
/// was handed, this is the test that says so.
#[tokio::test]
async fn a_rolled_back_transaction_leaves_neither_asset_nor_transaction() {
    let (pool, user) = db_with_user("rolled_back_batch").await;
    let pid = seed_portfolio(&pool, user, "Seam", "USD").await;

    let mut conn = pool.acquire().await.unwrap();
    let mut tx = conn.begin().await.unwrap();

    let asset = assets::insert(&mut tx, pid, &asset_create("ACME"))
        .await
        .expect("asset insert");
    transactions::insert(&mut tx, asset.id, &txn_create(TxType::Buy, "10", "100.50"))
        .await
        .expect("transaction insert");

    tx.rollback().await.unwrap();
    drop(conn);

    assert_eq!(
        counts(&pool).await,
        (0, 0),
        "a rolled back batch must leave no asset and no transaction behind"
    );
}

/// The same two writes committed are visible, and the transaction row really points at
/// the asset row created in the same transaction — which is only possible because both
/// services take the caller's connection.
#[tokio::test]
async fn a_committed_transaction_writes_both_rows_linked() {
    let (pool, user) = db_with_user("committed_batch").await;
    let pid = seed_portfolio(&pool, user, "Seam", "USD").await;

    let mut conn = pool.acquire().await.unwrap();
    let mut tx = conn.begin().await.unwrap();

    let asset = assets::insert(&mut tx, pid, &asset_create("ACME"))
        .await
        .expect("asset insert");
    let written = transactions::insert(&mut tx, asset.id, &txn_create(TxType::Buy, "10", "100.50"))
        .await
        .expect("transaction insert");

    tx.commit().await.unwrap();
    drop(conn);

    assert_eq!(counts(&pool).await, (1, 1));
    let (asset_id,): (i64,) = sqlx::query_as("SELECT asset_id FROM transactions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        asset_id, written.asset_id,
        "the transaction must reference the asset created in the same transaction"
    );
    assert_eq!(asset.portfolio_id, pid);
}

/// A `SPLIT` with a zero price is a ratio of zero, which is not a ratio. The rule used
/// to live in the handler; it is pinned here so the extraction cannot lose it, and the
/// rejected write must not have reached the table.
#[tokio::test]
async fn a_split_with_a_zero_price_is_refused_and_writes_nothing() {
    let (pool, user) = db_with_user("split_zero_price").await;
    let pid = seed_portfolio(&pool, user, "Seam", "USD").await;

    let mut conn = pool.acquire().await.unwrap();
    let asset = assets::insert(&mut conn, pid, &asset_create("ACME"))
        .await
        .expect("asset insert");

    let err = transactions::insert(&mut conn, asset.id, &txn_create(TxType::Split, "2", "0"))
        .await
        .expect_err("a zero-price split must be refused");
    assert_eq!(err, WriteError::InvalidSplit);

    drop(conn);
    assert_eq!(
        counts(&pool).await.1,
        0,
        "a refused write must not leave a row behind"
    );
}

/// The second insert of the same symbol in the same portfolio is a collision the
/// service reports by cause, not as an opaque database error — which is what lets the
/// HTTP layer answer 400 and a future agent-facing layer answer something specific.
#[tokio::test]
async fn a_duplicate_symbol_is_reported_as_a_collision_not_a_database_error() {
    let (pool, user) = db_with_user("duplicate_symbol").await;
    let pid = seed_portfolio(&pool, user, "Seam", "USD").await;

    let mut conn = pool.acquire().await.unwrap();
    assets::insert(&mut conn, pid, &asset_create("ACME"))
        .await
        .expect("first insert");

    let err = assets::insert(&mut conn, pid, &asset_create("acme"))
        .await
        .expect_err("the second insert of the same symbol must be refused");
    assert_eq!(err, WriteError::SymbolExists);
}

/// The stored spelling is canonical for both columns, by two different routes.
///
/// The symbol is normalized at run time inside the service, so no caller can skip it by
/// calling the service instead of the endpoint. The type is no longer normalized at all:
/// it arrives as `TxType`, whose `as_str()` is the only spelling it can produce, so there
/// is nothing left to forget. Both assertions stay because they are asserting different
/// things — one is a runtime guarantee, the other is a type-system guarantee, and a future
/// edit that reintroduces a stringly-typed type would fail the second one at compile time
/// rather than here.
#[tokio::test]
async fn the_service_stores_the_canonical_form() {
    let (pool, user) = db_with_user("uppercase_normalization").await;
    let pid = seed_portfolio(&pool, user, "Seam", "USD").await;

    let mut conn = pool.acquire().await.unwrap();
    let asset = assets::insert(&mut conn, pid, &asset_create("acme"))
        .await
        .expect("asset insert");
    transactions::insert(&mut conn, asset.id, &txn_create(TxType::Buy, "10", "100.50"))
        .await
        .expect("transaction insert");
    drop(conn);

    let (symbol,): (String,) = sqlx::query_as("SELECT symbol FROM assets")
        .fetch_one(&pool)
        .await
        .unwrap();
    let (kind,): (String,) = sqlx::query_as("SELECT type FROM transactions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(symbol, "ACME", "the symbol must be stored uppercased");
    assert_eq!(
        kind, "BUY",
        "the stored type is the enum's spelling, not whatever the caller spelled"
    );
}

/// The constraint behind the check, asserted rather than assumed.
///
/// `a_duplicate_symbol_is_reported_as_a_collision_not_a_database_error` proves the service is
/// careful. It cannot prove anything is underneath it, and for the whole life of this schema
/// nothing was: the check was a `SELECT`-then-`INSERT` with a window, so two concurrent
/// writers each stored a row for one symbol and split its cost basis. This bypasses the
/// service entirely and asks Postgres, which is the only way to tell a real constraint from a
/// careful-looking convention.
///
/// The lowercase spelling is the point of the second insert. The index is on
/// `upper(symbol)`, so `acme` beside `ACME` is a violation; an index on the bare column would
/// have allowed it and looked exactly as reassuring in a `\d` listing.
#[tokio::test]
async fn the_schema_rejects_a_second_asset_for_one_symbol_in_one_portfolio() {
    let (pool, user) = db_with_user("asset_symbol_unique").await;
    let pid = seed_portfolio(&pool, user, "Seam", "USD").await;

    let mut conn = pool.acquire().await.unwrap();
    assets::insert(&mut conn, pid, &asset_create("ACME"))
        .await
        .expect("first insert");
    drop(conn);

    for spelling in ["ACME", "acme", "Acme"] {
        let dup = sqlx::query(
            "INSERT INTO assets (portfolio_id, symbol, name, asset_type, currency)
             VALUES ($1, $2, $3, 'EQUITY', 'USD')",
        )
        .bind(pid)
        .bind(spelling)
        .bind("ACME Corp")
        .execute(&pool)
        .await;
        assert!(
            dup.is_err(),
            "`{spelling}` beside the stored `ACME` must be rejected by the index, not appended"
        );
        // Vacuous-pass guard: without this, a typo in the INSERT (a NOT NULL column left out,
        // most likely) makes every iteration "fail" for a reason that has nothing to do with
        // uniqueness, and the test reports success while proving nothing.
        let e = dup.err().unwrap().to_string();
        assert!(
            e.contains("duplicate key value") && e.contains("uq_assets_portfolio_symbol"),
            "`{spelling}` was refused, but not by the index: {e}"
        );
    }

    // And the rejected writes left nothing behind.
    let (rows,): (i64,) = sqlx::query_as("SELECT count(*) FROM assets WHERE portfolio_id = $1")
        .bind(pid)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 1, "one symbol, one row");
}

/// The same symbol in a different portfolio is a different asset, and must stay insertable.
///
/// The index leads with `portfolio_id` for exactly this reason. A unique index on `symbol`
/// alone would be a plausible-looking mistake — it would pass every test in this file except
/// this one, and it would make it impossible to hold the same security in two portfolios,
/// which is the ordinary case for anyone who tracks a tax-free wrapper separately.
#[tokio::test]
async fn the_same_symbol_in_two_portfolios_is_two_assets() {
    let (pool, user) = db_with_user("asset_symbol_scoped_per_portfolio").await;
    let one = seed_portfolio(&pool, user, "Taxable", "USD").await;
    let two = seed_portfolio(&pool, user, "Wrapper", "USD").await;

    let mut conn = pool.acquire().await.unwrap();
    assets::insert(&mut conn, one, &asset_create("ACME"))
        .await
        .expect("first portfolio");
    assets::insert(&mut conn, two, &asset_create("ACME"))
        .await
        .expect("the same symbol in a second portfolio is not a collision");
}

/// A symbol stored in a spelling the write path never produces is still found by the check.
///
/// This is the regression test for changing the lookup to `upper(symbol) = $2`. Such a row is
/// reachable — a hand-authored restore bundle inserts `&a.symbol` untouched, and so does any
/// psql session — and while the bare-column comparison missed it, re-importing that symbol
/// sailed past the check and hit the index as a raw database error: right answer, wrong layer,
/// and a 500 where the API has a 400 with a name.
///
/// It is also why `0006` does not normalize the column. Normalizing would have made this row
/// unreachable by detaching its price history instead.
#[tokio::test]
async fn a_lowercase_row_is_found_by_the_check_rather_than_slipping_past_it() {
    let (pool, user) = db_with_user("asset_symbol_legacy_case").await;
    let pid = seed_portfolio(&pool, user, "Seam", "USD").await;

    sqlx::query(
        "INSERT INTO assets (portfolio_id, symbol, name, asset_type, currency)
         VALUES ($1, 'acme', 'ACME Corp', 'EQUITY', 'USD')",
    )
    .bind(pid)
    .execute(&pool)
    .await
    .unwrap();

    let mut conn = pool.acquire().await.unwrap();
    let err = assets::insert(&mut conn, pid, &asset_create("ACME"))
        .await
        .expect_err("the legacy lowercase row is the same asset and must be reported as one");
    assert_eq!(
        err,
        WriteError::SymbolExists,
        "a collision the service can name, not a database error from the index"
    );
}

/// One ISIN, two venues, one portfolio: the case D1 exists for.
///
/// The check that used to refuse this is `SELECT id … WHERE portfolio_id = $1 AND isin = $2`,
/// which treats a fund listed in Xetra and Amsterdam as one asset and makes the second listing
/// impossible to record. Identity is (ISIN, venue), not ISIN alone.
#[tokio::test]
async fn two_listings_of_one_fund_can_both_be_stored() {
    let (pool, user) = db_with_user("two_listings_one_fund").await;
    let port = seed_portfolio(&pool, user, "Listings", "EUR").await;

    let a = assets::insert(
        &mut pool.acquire().await.unwrap(),
        port,
        &create_with("VWCE", Some("IE00BK5BQT80"), Some("XETR")),
    )
    .await;
    let b = assets::insert(
        &mut pool.acquire().await.unwrap(),
        port,
        &create_with("VWCE2", Some("IE00BK5BQT80"), Some("XAMS")),
    )
    .await;
    assert!(a.is_ok(), "first listing: {a:?}");
    assert!(
        b.is_ok(),
        "second listing of the same ISIN at another venue: {b:?}"
    );
}

#[tokio::test]
async fn the_same_isin_at_the_same_venue_is_still_refused() {
    let (pool, user) = db_with_user("same_isin_same_venue").await;
    let port = seed_portfolio(&pool, user, "Dup", "EUR").await;
    let mut conn = pool.acquire().await.unwrap();
    assets::insert(
        &mut conn,
        port,
        &create_with("AAA", Some("IE00BK5BQT80"), Some("XETR")),
    )
    .await
    .unwrap();
    let again = assets::insert(
        &mut conn,
        port,
        &create_with("BBB", Some("IE00BK5BQT80"), Some("XETR")),
    )
    .await;
    assert_eq!(again.unwrap_err(), WriteError::IsinExists);
}

#[tokio::test]
async fn two_null_venue_rows_with_one_isin_are_refused() {
    // Neither write can prove a different listing, so the second is the same asset. A plain
    // `exchange IS NOT DISTINCT FROM $3` was considered and is not enough on its own: it is
    // true here, but false for a known venue written against an unknown one.
    let (pool, user) = db_with_user("null_venue_dup").await;
    let port = seed_portfolio(&pool, user, "NullVenue", "EUR").await;
    let mut conn = pool.acquire().await.unwrap();
    assets::insert(
        &mut conn,
        port,
        &create_with("AAA", Some("IE00BK5BQT80"), None),
    )
    .await
    .unwrap();
    let again = assets::insert(
        &mut conn,
        port,
        &create_with("BBB", Some("IE00BK5BQT80"), None),
    )
    .await;
    assert_eq!(
        again.unwrap_err(),
        WriteError::IsinExists,
        "two unknown venues cannot prove a different listing"
    );
}

#[tokio::test]
async fn a_lowercase_mic_is_stored_uppercase_not_500() {
    let (pool, user) = db_with_user("lowercase_mic").await;
    let port = seed_portfolio(&pool, user, "Case", "EUR").await;
    let a = assets::insert(
        &mut pool.acquire().await.unwrap(),
        port,
        &create_with("AAA", None, Some("xetr")),
    )
    .await
    .expect("a lowercase venue is normalised, not rejected by the CHECK");
    assert_eq!(a.exchange.as_deref(), Some("XETR"));
}

#[tokio::test]
async fn an_unknown_mic_is_a_named_refusal_not_a_database_error() {
    let (pool, user) = db_with_user("unknown_mic").await;
    let port = seed_portfolio(&pool, user, "Unknown", "EUR").await;
    let bad = assets::insert(
        &mut pool.acquire().await.unwrap(),
        port,
        &create_with("AAA", None, Some("ZZZZ")),
    )
    .await;
    assert_eq!(bad.unwrap_err(), WriteError::MicInvalid);
}

/// An unknown venue cannot prove a different listing, however it got to the check.
///
/// `IS NOT DISTINCT FROM` alone treated NULL as its own venue, so a staged import — which
/// carries no MIC, `agent/staging.rs` fills `exchange` with the empty string — silently
/// duplicated a fund already stored with `XETR` and split its cost basis. Before the venue
/// existed, `isin = $2` matched regardless of venue and refused it. Only two *known* and
/// different venues may coexist; anything else is the same asset.
#[tokio::test]
async fn an_unknown_venue_cannot_create_a_second_asset_for_a_known_isin() {
    let (pool, user) = db_with_user("unknown_venue_no_second").await;
    let port = seed_portfolio(&pool, user, "NoSecond", "EUR").await;
    let mut conn = pool.acquire().await.unwrap();
    assets::insert(
        &mut conn,
        port,
        &create_with("AAA", Some("IE00BK5BQT80"), Some("XETR")),
    )
    .await
    .unwrap();
    let second = assets::insert(
        &mut conn,
        port,
        &create_with("BBB", Some("IE00BK5BQT80"), None),
    )
    .await;
    assert_eq!(second.unwrap_err(), WriteError::IsinExists);
}

/// The write path resolves the asset's identity, and stores what it learned.
///
/// `asset_pricing_identity` exists so a later read can price this asset by the symbol the
/// provider actually knows it under, rather than by the label a statement happened to carry.
/// The row has to be written by **the same transaction as the asset** — an asset priced by
/// its label because the identity write was lost is exactly the state §13.1 has to repair
/// later, and it is cheaper to never create it.
#[tokio::test]
async fn a_successful_resolution_writes_the_identity_row() {
    let (pool, user) = db_with_user("identity_row_written").await;
    let port = seed_portfolio(&pool, user, "Identity", "EUR").await;
    let resolver = FakeResolver::new(vec![(
        vec!["IE00BK5BQT80"],
        ResolveOutcome::Resolved {
            provider_symbol: "VWCE.DE".into(),
            ticker: Some("VWCE".into()),
            name: None,
            security_type: None,
        },
    )]);
    let client = Client::tracked(build_rocket_with_identity(pool.clone(), user, resolver))
        .await
        .unwrap();

    let resp = client
        .post(format!("/api/portfolios/{port}/assets"))
        .header(ContentType::JSON)
        .body(r#"{"symbol":"VWCE","name":"Vanguard","asset_type":"ETF","currency":"EUR","isin":"IE00BK5BQT80","exchange":"XETR"}"#)
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let created: serde_json::Value =
        serde_json::from_str(&resp.into_string().await.unwrap()).expect("the response is JSON");
    let asset_id = created["id"]
        .as_i64()
        .expect("the create answer carries the new asset's id");

    // Selected **by that id**, not `fetch_one` over the whole table: a row attached to the
    // wrong asset is the failure this test exists to rule out, and an unfiltered read would
    // have found it and passed.
    let row: (i64, String, String, String) = sqlx::query_as(
        "SELECT asset_id, provider, provider_symbol, source
           FROM asset_pricing_identity WHERE asset_id = $1",
    )
    .bind(asset_id)
    .fetch_one(&pool)
    .await
    .expect("the identity row belongs to the asset the response named");
    assert_eq!(
        row,
        (
            asset_id,
            "openfigi".to_string(),
            "VWCE.DE".to_string(),
            "human".to_string(),
        )
    );
}

/// D1's two values, produced from one resolution, over a real POST.
///
/// `GET /api/assets/lookup` pre-fills the create-asset form, so whatever it answers as
/// `symbol` becomes `assets.symbol`, which D1 calls the human label. The create's write path
/// resolves the same ISIN again and stores the provider's spelling in
/// `asset_pricing_identity.provider_symbol`. For a Xetra listing those are `VWCE` and
/// `VWCE.DE`, and this test exists to keep them from collapsing into one another: a route
/// that answered the suffixed spelling puts a provider dialect in a user's label, and a
/// write path that stored the label would ask the provider for a string it does not serve.
#[tokio::test]
async fn the_label_prefilled_and_the_provider_symbol_stored_are_the_two_d1_values() {
    let (pool, user) = db_with_user("d1_two_values").await;
    let port = seed_portfolio(&pool, user, "D1", "EUR").await;
    let resolver = FakeResolver::new(vec![(
        vec!["IE00BK5BQT80"],
        ResolveOutcome::Resolved {
            provider_symbol: "VWCE.DE".into(),
            ticker: Some("VWCE".into()),
            name: Some("Vanguard FTSE All-World".into()),
            security_type: Some("ETF".into()),
        },
    )]);
    let client = Client::tracked(build_rocket_with_identity(pool.clone(), user, resolver))
        .await
        .unwrap();

    // 1. What the form pre-fills.
    let lookup = client
        .get("/api/assets/lookup?isin=IE00BK5BQT80")
        .dispatch()
        .await;
    assert_eq!(lookup.status(), Status::Ok);
    let answered: serde_json::Value =
        serde_json::from_str(&lookup.into_string().await.unwrap()).expect("the lookup is JSON");
    assert_eq!(answered["symbol"], "VWCE", "the label, not Xetra's spelling");
    assert_eq!(answered["asset_type"], "ETF");

    // 2. The user submits the pre-filled label, and the write path stores the derived
    //    spelling beside it.
    let resp = client
        .post(format!("/api/portfolios/{port}/assets"))
        .header(ContentType::JSON)
        .body(r#"{"symbol":"VWCE","name":"Vanguard FTSE All-World","asset_type":"ETF","currency":"EUR","isin":"IE00BK5BQT80","exchange":"XETR"}"#)
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let created: serde_json::Value =
        serde_json::from_str(&resp.into_string().await.unwrap()).expect("the response is JSON");
    let asset_id = created["id"]
        .as_i64()
        .expect("the create answer carries the new asset's id");

    let label: String = sqlx::query_scalar("SELECT symbol FROM assets WHERE id = $1")
        .bind(asset_id)
        .fetch_one(&pool)
        .await
        .expect("the asset exists");
    let provider_symbol: String = sqlx::query_scalar(
        "SELECT provider_symbol FROM asset_pricing_identity WHERE asset_id = $1",
    )
    .bind(asset_id)
    .fetch_one(&pool)
    .await
    .expect("the identity row exists");

    assert_eq!(label, "VWCE");
    assert_eq!(provider_symbol, "VWCE.DE");
    assert_ne!(label, provider_symbol, "D1 keeps these two distinct");
}

/// §7's import column: a resolution failure is not a write failure.
///
/// Without this, a provider outage becomes a create outage — and it would take out the whole
/// CSV import path, because every row of it creates an asset. The asset is stored
/// identity-less and priced by its label, which is the state §13.1 repairs later; refusing
/// the write instead would leave the user with no way to record a holding at all.
#[tokio::test]
async fn a_provider_outage_still_creates_the_asset_without_an_identity_row() {
    let (pool, user) = db_with_user("outage_still_creates").await;
    let port = seed_portfolio(&pool, user, "Outage", "EUR").await;
    let resolver = FakeResolver::always(ResolveOutcome::ProviderDown);
    let client = Client::tracked(build_rocket_with_identity(pool.clone(), user, resolver))
        .await
        .unwrap();

    let resp = client
        .post(format!("/api/portfolios/{port}/assets"))
        .header(ContentType::JSON)
        .body(r#"{"symbol":"AAA","name":"A","asset_type":"STOCK","currency":"EUR","isin":"IE00BK5BQT80"}"#)
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok, "the asset is created; only the cache is empty");

    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM asset_pricing_identity")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0);
}

/// O8 at the HTTP surface: an ISIN with several listings is a `200` carrying the candidates
/// and no symbol.
///
/// The status decision is a one-line `match` on `IsinLookup::into_body`, and the unit tests in
/// `api_routes::lookup` pin the mapping — but not the wire status, because
/// `tests/auth_test.rs` only ever asserts this route's `401`: it is excluded from the
/// authenticated sweep precisely because reaching its handler can make a live provider call.
/// So this is the only place the status for an ambiguous ISIN is pinned end to end. A `404`
/// here is what the route answered before O8 (after trying Yahoo); a `200` with a symbol is
/// the guess O8 removes.
#[tokio::test]
async fn an_ambiguous_isin_answers_200_with_its_candidates_and_no_symbol() {
    let (pool, user) = db_with_user("ambiguous_lookup_200").await;
    let resolver = FakeResolver::new(vec![(
        vec!["IE00BK5BQT80"],
        ResolveOutcome::Ambiguous(vec![
            Candidate {
                provider_symbol: "VWCE.DE".into(),
                exch_code: "GY".into(),
                mic: Some("XETR".into()),
                name: "Vanguard FTSE All-World".into(),
            },
            Candidate {
                provider_symbol: "VWCE.F".into(),
                exch_code: "GF".into(),
                mic: Some("XFRA".into()),
                name: "Vanguard FTSE All-World".into(),
            },
        ]),
    )]);
    let client = Client::tracked(build_rocket_with_identity(pool, user, resolver))
        .await
        .unwrap();

    let resp = client
        .get("/api/assets/lookup?isin=IE00BK5BQT80")
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok, "several listings is an answer, not a 404");
    let answered: serde_json::Value =
        serde_json::from_str(&resp.into_string().await.unwrap()).expect("the lookup is JSON");
    assert_eq!(
        answered["symbol"],
        serde_json::Value::Null,
        "nothing may be picked for the caller: {answered}"
    );
    assert_eq!(answered["name"], serde_json::Value::Null);
    assert_eq!(answered["asset_type"], serde_json::Value::Null);
    assert_eq!(answered["candidates"][0]["provider_symbol"], "VWCE.DE");
    assert_eq!(answered["candidates"][1]["exch_code"], "GF");
}
