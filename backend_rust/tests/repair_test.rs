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
//!
//! `--force` is the other half of O9: the cache has no TTL, so a *wrong* resolution never
//! expires and needs an explicit way to be replaced. Force re-resolves any asset whose
//! identity is not a human's, never touches a human's row, and writes only under `--apply`.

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

/// An identity row as a previous run left it.
///
/// `resolved_at` is backdated so that a re-resolve which writes the same symbol is still
/// observable: `upsert_identity` refreshes that date, so a row nobody wrote keeps the old one.
/// `'human'` is a legal `source` (`0007`'s `CHECK`) that no code writes yet — the route that
/// would is §12's deferred editor — which is why forcing one is the test's job here.
async fn seed_identity(pool: &DbPool, asset_id: i64, symbol: &str, source: &str) {
    sqlx::query(
        "INSERT INTO asset_pricing_identity
             (asset_id, provider, provider_symbol, source, resolved_at)
         VALUES ($1, 'openfigi', $2, $3, DATE '2020-01-01')",
    )
    .bind(asset_id)
    .bind(symbol)
    .bind(source)
    .execute(pool)
    .await
    .unwrap();
}

/// The whole identity table, so a test can assert both the symbol and that no second row
/// appeared beside it.
async fn identity_rows(pool: &DbPool) -> Vec<(i64, String, String, chrono::NaiveDate)> {
    sqlx::query_as(
        "SELECT asset_id, provider_symbol, source, resolved_at FROM asset_pricing_identity
          ORDER BY asset_id",
    )
    .fetch_all(pool)
    .await
    .unwrap()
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

    let report = reresolve_identity(&pool, &resolver, false, false)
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
                mic: Some("XETR".into()),
                name: "Vanguard FTSE All-World".into(),
            }]),
        ),
    ]);

    let report = reresolve_identity(&pool, &resolver, true, false)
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

    let report = reresolve_identity(&pool, &resolver, true, false)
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

    let report = reresolve_identity(&pool, &resolver, true, false)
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

    reresolve_identity(&pool, &resolver, true, false)
        .await
        .expect("the first apply writes");
    let before: (String, chrono::NaiveDate) =
        sqlx::query_as("SELECT provider_symbol, resolved_at FROM asset_pricing_identity")
            .fetch_one(&pool)
            .await
            .unwrap();
    let report = reresolve_identity(&pool, &resolver, true, false)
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
    let report = reresolve_identity(&pool, &resolver, false, false)
        .await
        .expect("the dry run reads");
    assert_eq!(report.no_isin, 1);
}

/// A previous run's resolution is not permanent: `--force` replaces it.
///
/// This is the gap O9 knowingly left. "No TTL" means an automated resolution never expires,
/// so a symbol that was wrong when it was stored would otherwise be wrong forever — the
/// ticker-reuse case in §11, and a stale suffix after a listing change. `assets::upsert_identity`
/// already replaces a row on `(asset_id, provider)`; force is what makes the command reach it.
#[tokio::test]
async fn force_re_resolves_an_automated_row_and_reports_the_change() {
    let (pool, user) = db_with_user("repair_force_automated").await;
    let (_, asset) = seed_with_isin(&pool, user, "VWCE", "IE00BK5BQT80").await;
    seed_identity(&pool, asset, "VWCE.AS", "isin+venue").await;
    let resolver = FakeResolver::new(vec![(
        vec!["IE00BK5BQT80"],
        ResolveOutcome::Resolved {
            provider_symbol: "VWCE.DE".into(),
            ticker: Some("VWCE".into()),
            name: None,
            security_type: None,
        },
    )]);

    let report = reresolve_identity(&pool, &resolver, true, true)
        .await
        .expect("the forced apply writes to the database");
    assert_eq!((report.resolved, report.changed), (1, 1));

    let rows = identity_rows(&pool).await;
    assert_eq!(
        rows.len(),
        1,
        "the row is replaced in place, not added beside the old one"
    );
    assert_eq!(rows[0].0, asset);
    assert_eq!(
        rows[0].1, "VWCE.DE",
        "the previous resolution is replaced, not kept"
    );
}

/// A human's listing choice outranks the resolver permanently (§14 O9), forced or not.
///
/// The resolver is scripted to answer *differently* from the stored row, so a run that
/// overwrote it would be visible as a changed symbol. Without force this asset is not a
/// candidate at all (it has a row); with force the only thing keeping it out of the write is
/// the `source='human'` guard, which is what this asserts. The backdated `resolved_at` is the
/// second half: not touching the row means not even refreshing its date.
#[tokio::test]
async fn force_leaves_a_human_row_alone_even_when_the_resolver_would_answer_differently() {
    let (pool, user) = db_with_user("repair_force_human").await;
    let (_, asset) = seed_with_isin(&pool, user, "VWCE", "IE00BK5BQT80").await;
    seed_identity(&pool, asset, "VWCE.AS", "human").await;
    let resolver = FakeResolver::new(vec![(
        vec!["IE00BK5BQT80"],
        ResolveOutcome::Resolved {
            provider_symbol: "VWCE.DE".into(),
            ticker: Some("VWCE".into()),
            name: None,
            security_type: None,
        },
    )]);

    let report = reresolve_identity(&pool, &resolver, true, true)
        .await
        .expect("the forced apply reads the database");
    assert_eq!(
        (report.resolved, report.changed),
        (0, 0),
        "a human row is not even asked about, so nothing was resolved or changed"
    );

    let rows = identity_rows(&pool).await;
    assert_eq!(rows.len(), 1, "no second row was written beside the human's");
    assert_eq!(
        rows[0],
        (
            asset,
            "VWCE.AS".to_string(),
            "human".to_string(),
            chrono::NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
        ),
        "the human's symbol and date are exactly as they were"
    );
}

/// `--force` alone is still a dry run: it prints what would change and writes nothing.
#[tokio::test]
async fn force_without_apply_writes_nothing() {
    let (pool, user) = db_with_user("repair_force_dry_run").await;
    let (_, asset) = seed_with_isin(&pool, user, "VWCE", "IE00BK5BQT80").await;
    seed_identity(&pool, asset, "VWCE.AS", "isin+venue").await;
    let resolver = FakeResolver::new(vec![(
        vec!["IE00BK5BQT80"],
        ResolveOutcome::Resolved {
            provider_symbol: "VWCE.DE".into(),
            ticker: Some("VWCE".into()),
            name: None,
            security_type: None,
        },
    )]);

    let report = reresolve_identity(&pool, &resolver, false, true)
        .await
        .expect("a dry run reads the database");
    assert_eq!(
        (report.resolved, report.changed),
        (1, 1),
        "the dry run reports what would change"
    );

    let rows = identity_rows(&pool).await;
    assert_eq!(
        rows,
        vec![(
            asset,
            "VWCE.AS".to_string(),
            "isin+venue".to_string(),
            chrono::NaiveDate::from_ymd_opt(2020, 1, 1).unwrap(),
        )],
        "nothing is written, and the row keeps its symbol and its date"
    );
}

/// A second `--apply --force` re-resolves again (that is what force means) but changes
/// nothing: one row, the same symbol, and `changed` reports zero.
#[tokio::test]
async fn a_second_force_apply_leaves_one_row_with_the_same_symbol() {
    let (pool, user) = db_with_user("repair_force_idempotent").await;
    let (_, asset) = seed_with_isin(&pool, user, "VWCE", "IE00BK5BQT80").await;
    seed_identity(&pool, asset, "VWCE.AS", "isin+venue").await;
    let resolver = FakeResolver::new(vec![(
        vec!["IE00BK5BQT80"],
        ResolveOutcome::Resolved {
            provider_symbol: "VWCE.DE".into(),
            ticker: Some("VWCE".into()),
            name: None,
            security_type: None,
        },
    )]);

    let first = reresolve_identity(&pool, &resolver, true, true)
        .await
        .expect("the first forced apply writes");
    assert_eq!(first.changed, 1);
    let second = reresolve_identity(&pool, &resolver, true, true)
        .await
        .expect("the second forced apply reads");
    assert_eq!(
        (second.resolved, second.changed),
        (1, 0),
        "force asks again; the answer is the one already stored, so nothing changed"
    );

    let rows = identity_rows(&pool).await;
    assert_eq!(rows.len(), 1, "still one row");
    assert_eq!(rows[0].1, "VWCE.DE");
    assert_eq!(rows[0].2, "isin-unique", "the source follows the new resolution");
}

/// Force is also a repair: an asset with no identity row at all is filled by the same run.
///
/// This is the clause `--force` shares with the default mode, and the reason it is easy to
/// lose: every other force test seeds a row, so a candidate query that only looked at
/// existing rows would leave the tests green and silently skip every pre-resolver asset the
/// command exists for. The two assets are asserted by id and symbol so the fill is named
/// rather than inferred from a count.
#[tokio::test]
async fn force_also_fills_a_missing_row() {
    let (pool, user) = db_with_user("repair_force_fills_missing").await;
    let (_, filled) = seed_with_isin(&pool, user, "VWCE", "IE00BK5BQT80").await;
    let (_, replaced) = seed_with_isin(&pool, user, "AAA", "US0378331005").await;
    seed_identity(&pool, replaced, "AAPL.OLD", "isin+venue").await;
    let resolver = FakeResolver::new(vec![
        (
            vec!["IE00BK5BQT80"],
            ResolveOutcome::Resolved {
                provider_symbol: "VWCE.DE".into(),
                ticker: Some("VWCE".into()),
                name: None,
                security_type: None,
            },
        ),
        (
            vec!["US0378331005"],
            ResolveOutcome::Resolved {
                provider_symbol: "AAPL".into(),
                ticker: Some("AAPL".into()),
                name: None,
                security_type: None,
            },
        ),
    ]);

    let report = reresolve_identity(&pool, &resolver, true, true)
        .await
        .expect("the forced apply writes to the database");
    assert_eq!(
        (report.resolved, report.changed),
        (2, 2),
        "one row was filled and one replaced; both are changes the operator could not see before"
    );

    let rows = identity_rows(&pool).await;
    assert_eq!(
        rows.iter().map(|row| (row.0, row.1.as_str())).collect::<Vec<_>>(),
        vec![(filled, "VWCE.DE"), (replaced, "AAPL")],
        "the asset that had no row got one, and the asset that had one was re-resolved"
    );
}

/// A re-resolution that changes the symbol invalidates the closes fetched under the old one.
///
/// `asset_prices` is keyed by `asset_id`, so the rows survive an identity edit; the price
/// readers answer from that table before they ask the provider, so without this the forced
/// run would leave the asset served as the old listing's series — permanently, for a closed
/// historical window, because the freshness rule sees the old rows covering it.
#[tokio::test]
async fn force_clears_the_closes_fetched_under_the_old_symbol() {
    let (pool, user) = db_with_user("repair_force_clears_prices").await;
    let (_, asset) = seed_with_isin(&pool, user, "VWCE", "IE00BK5BQT80").await;
    seed_identity(&pool, asset, "VWCE.AS", "isin+venue").await;
    common::seed_price(&pool, asset, chrono::NaiveDate::from_ymd_opt(2024, 1, 15).unwrap(), "84.20").await;
    let resolver = FakeResolver::new(vec![(
        vec!["IE00BK5BQT80"],
        ResolveOutcome::Resolved {
            provider_symbol: "VWCE.DE".into(),
            ticker: Some("VWCE".into()),
            name: None,
            security_type: None,
        },
    )]);

    let report = reresolve_identity(&pool, &resolver, true, true)
        .await
        .expect("the forced apply writes");
    assert_eq!(report.changed, 1);

    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM asset_prices WHERE asset_id = $1")
        .bind(asset)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 0, "the new symbol must not inherit the old listing's closes");
}

/// The same run with the same symbol keeps the closes: there is nothing to invalidate.
#[tokio::test]
async fn a_forced_run_that_keeps_the_symbol_keeps_the_closes() {
    let (pool, user) = db_with_user("repair_force_keeps_prices").await;
    let (_, asset) = seed_with_isin(&pool, user, "VWCE", "IE00BK5BQT80").await;
    seed_identity(&pool, asset, "VWCE.DE", "isin+venue").await;
    common::seed_price(&pool, asset, chrono::NaiveDate::from_ymd_opt(2024, 1, 15).unwrap(), "84.20").await;
    let resolver = FakeResolver::new(vec![(
        vec!["IE00BK5BQT80"],
        ResolveOutcome::Resolved {
            provider_symbol: "VWCE.DE".into(),
            ticker: Some("VWCE".into()),
            name: None,
            security_type: None,
        },
    )]);

    let report = reresolve_identity(&pool, &resolver, true, true)
        .await
        .expect("the forced apply writes");
    assert_eq!(report.changed, 0);

    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM asset_prices WHERE asset_id = $1")
        .bind(asset)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(n, 1, "an unchanged symbol is not a reason to throw the history away");
}
