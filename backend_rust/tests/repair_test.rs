//! The repair command: resolving the assets that predate the resolver (§13.1, O6).
//!
//! Resolution happens **on write**, so every asset stored before the resolver existed has no
//! identity row — and a restore reproduces that state, because the bundle deliberately does
//! not carry identity. Without this command, 1a only helps rows created after it.
//!
//! What these tests pin is the command's *decision* rules, not its printing: a dry run writes
//! nothing; `--apply` writes only what resolved and leaves an ambiguous row for a human; a
//! rate-limited row does not take a resolved row down with it; a second run is a no-op; and the
//! count of assets that have no ISIN at all — the CSV-imported population, which no resolver
//! can help — is reported rather than silently skipped.

mod common;

use std::time::Duration;

use backend_rust::db::DbPool;
use backend_rust::repair::reresolve_identity;
use backend_rust::services::identity::{Candidate, FakeResolver, ResolveOutcome};
use common::{db_with_user, seed_portfolio};

/// One asset with no identity row: the state every pre-resolver asset is in.
///
/// Written with plain SQL rather than through `services::assets::insert` because the fixture
/// is the *absence* of resolution, not the write path's behaviour, and an empty `isin` has to
/// land as `NULL` — the value the write path stores for "no ISIN" and the one the CSV import
/// leaves behind.
async fn seed_with_isin(pool: &DbPool, user: i64, symbol: &str, isin: &str) -> (i64, i64) {
    let portfolio_id = seed_portfolio(pool, user, &format!("{symbol} portfolio"), "EUR").await;
    let isin = (!isin.is_empty()).then(|| isin.to_string());
    let asset_id: i64 = sqlx::query_scalar(
        "INSERT INTO assets (portfolio_id, symbol, name, asset_type, currency, isin)
         VALUES ($1, $2, $2, 'ETF', 'EUR', $3) RETURNING id",
    )
    .bind(portfolio_id)
    .bind(symbol)
    .bind(isin.as_deref())
    .fetch_one(pool)
    .await
    .unwrap();
    (portfolio_id, asset_id)
}

#[tokio::test]
async fn a_dry_run_writes_nothing() {
    let (pool, user) = db_with_user("repair_dry_run").await;
    let (_, asset) = seed_with_isin(&pool, user, "VWCE", "IE00BK5BQT80").await;
    let resolver = FakeResolver::new(vec![(
        vec!["IE00BK5BQT80"],
        ResolveOutcome::Resolved {
            provider_symbol: "VWCE.DE".into(),
            ticker: Some("VWCE".into()),
            name: None,
            security_type: None,
        },
    )]);

    let report = reresolve_identity(&pool, &resolver, false)
        .await
        .expect("a dry run reads the database");
    assert_eq!(report.resolved, 1, "the dry run still reports what it would write");
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM asset_pricing_identity")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0, "a dry run writes nothing");

    // Named, so a future change that writes the row for *some* asset is still a failure here
    // rather than a count the next test would have to be adjusted to.
    let rows: Vec<i64> = sqlx::query_scalar("SELECT asset_id FROM asset_pricing_identity")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!(!rows.contains(&asset));
}

#[tokio::test]
async fn apply_writes_only_resolved_rows_and_leaves_ambiguous_alone() {
    let (pool, user) = db_with_user("repair_apply").await;
    let (_, resolved) = seed_with_isin(&pool, user, "AAA", "US0378331005").await;
    let (_, ambiguous) = seed_with_isin(&pool, user, "BBB", "IE00BK5BQT80").await;
    let resolver = FakeResolver::new(vec![
        (
            vec!["US0378331005"],
            ResolveOutcome::Resolved {
                provider_symbol: "AAPL".into(),
                ticker: Some("AAPL".into()),
                name: None,
                security_type: None,
            },
        ),
        (
            vec!["IE00BK5BQT80"],
            ResolveOutcome::Ambiguous(vec![Candidate {
                provider_symbol: "VWCE.DE".into(),
                exch_code: "GY".into(),
                name: "Vanguard FTSE All-World".into(),
            }]),
        ),
    ]);

    let report = reresolve_identity(&pool, &resolver, true)
        .await
        .expect("the apply run writes to the database");
    assert_eq!((report.resolved, report.ambiguous), (1, 1));

    let ids: Vec<i64> = sqlx::query_scalar("SELECT asset_id FROM asset_pricing_identity")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(
        ids,
        vec![resolved],
        "the ambiguous row is a human decision, not a guess"
    );
    assert!(!ids.contains(&ambiguous));

    let written: (String, String) = sqlx::query_as(
        "SELECT provider, provider_symbol FROM asset_pricing_identity WHERE asset_id = $1",
    )
    .bind(resolved)
    .fetch_one(&pool)
    .await
    .expect("the resolved row belongs to the asset that resolved");
    assert_eq!(written, ("openfigi".to_string(), "AAPL".to_string()));
}

/// A venue this deployment cannot map is not a venue, and the row must not say it was used.
///
/// `assets.exchange` has a `CHECK` for its case and none for membership, so a hand-edited,
/// restored or older-build value can be a string no MIC table knows. `ResolveQuery`'s contract
/// is that `mic` is already normalised and `outcome_for` reads anything else as "no venue
/// stated"; passing the raw value would make the listing match ignore the venue while `source`
/// still claimed `isin+venue` — the row would overstate how its symbol was chosen. The same
/// gate the create path applies (`api_routes::transactions`) is the fix, and `source` is where
/// it is observable: this fixture's answer is scripted, so the label is the whole assertion.
#[tokio::test]
async fn a_venue_that_is_not_a_mic_is_not_claimed_as_the_one_that_selected_the_listing() {
    let (pool, user) = db_with_user("repair_bogus_mic").await;
    let (_, asset) = seed_with_isin(&pool, user, "AAA", "US0378331005").await;
    // Only reachable by editing the row: `services::assets::insert` refuses an unknown MIC
    // (`WriteError::MicInvalid`), which is exactly why the repair command cannot assume the
    // column only ever holds values it recognises.
    sqlx::query("UPDATE assets SET exchange = 'ZZZZ' WHERE id = $1")
        .bind(asset)
        .execute(&pool)
        .await
        .unwrap();
    let resolver = FakeResolver::new(vec![(
        vec!["US0378331005"],
        ResolveOutcome::Resolved {
            provider_symbol: "AAPL".into(),
            ticker: Some("AAPL".into()),
            name: None,
            security_type: None,
        },
    )]);

    let report = reresolve_identity(&pool, &resolver, true)
        .await
        .expect("the apply run writes to the database");
    assert_eq!(report.resolved, 1);

    let source: String =
        sqlx::query_scalar("SELECT source FROM asset_pricing_identity WHERE asset_id = $1")
            .bind(asset)
            .fetch_one(&pool)
            .await
            .expect("the resolved row exists");
    assert_eq!(
        source, "isin-unique",
        "an unmappable venue selected nothing, so the row does not claim one did"
    );
}

/// One rate-limited answer must not cost the row that resolved beside it.
///
/// §7 makes an outcome per item, never per batch, and the repair repeats that: the write is
/// per resolved row, and a chunk is not abandoned because one row in it was throttled. Without
/// this the command would be all-or-nothing against a provider that throttles precisely when
/// the import is large, which is when an operator reaches for it.
#[tokio::test]
async fn a_rate_limited_row_does_not_take_the_row_that_resolved_down_with_it() {
    let (pool, user) = db_with_user("repair_rate_limited").await;
    let (_, resolved) = seed_with_isin(&pool, user, "AAA", "US0378331005").await;
    let (_, limited) = seed_with_isin(&pool, user, "BBB", "IE00BK5BQT80").await;
    let resolver = FakeResolver::new(vec![
        (
            vec!["US0378331005"],
            ResolveOutcome::Resolved {
                provider_symbol: "AAPL".into(),
                ticker: Some("AAPL".into()),
                name: None,
                security_type: None,
            },
        ),
        (
            vec!["IE00BK5BQT80"],
            ResolveOutcome::RateLimited {
                retry_after: Some(Duration::from_secs(30)),
            },
        ),
    ]);

    let report = reresolve_identity(&pool, &resolver, true)
        .await
        .expect("a throttled row is not an error");
    assert_eq!((report.resolved, report.rate_limited), (1, 1));

    let ids: Vec<i64> = sqlx::query_scalar("SELECT asset_id FROM asset_pricing_identity")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(
        ids,
        vec![resolved],
        "the resolved row is written and the throttled one is left for the next run"
    );
    assert!(!ids.contains(&limited));
}

#[tokio::test]
async fn a_second_apply_changes_nothing() {
    let (pool, user) = db_with_user("repair_idempotent").await;
    seed_with_isin(&pool, user, "AAA", "US0378331005").await;
    let resolver = FakeResolver::new(vec![(
        vec!["US0378331005"],
        ResolveOutcome::Resolved {
            provider_symbol: "AAPL".into(),
            ticker: Some("AAPL".into()),
            name: None,
            security_type: None,
        },
    )]);

    reresolve_identity(&pool, &resolver, true)
        .await
        .expect("the first apply writes");
    let before: (String, chrono::NaiveDate) =
        sqlx::query_as("SELECT provider_symbol, resolved_at FROM asset_pricing_identity")
            .fetch_one(&pool)
            .await
            .unwrap();
    let report = reresolve_identity(&pool, &resolver, true)
        .await
        .expect("the second apply reads");
    let after: (String, chrono::NaiveDate) =
        sqlx::query_as("SELECT provider_symbol, resolved_at FROM asset_pricing_identity")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(report.resolved, 0, "a row already present is not re-resolved");
    assert_eq!(before, after);
}

#[tokio::test]
async fn it_reports_assets_it_cannot_repair_at_all() {
    // The CSV-imported population: no ISIN, so no resolver can help and §5.4's label
    // fallback is what keeps them pricing. The count is the operator's only signal.
    let (pool, user) = db_with_user("repair_no_isin").await;
    let (_, _) = seed_with_isin(&pool, user, "CCC", "").await;
    let resolver = FakeResolver::always(ResolveOutcome::ProviderDown);
    let report = reresolve_identity(&pool, &resolver, false)
        .await
        .expect("the dry run reads");
    assert_eq!(report.no_isin, 1);
}
