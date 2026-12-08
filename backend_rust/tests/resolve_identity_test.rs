mod common;
use backend_rust::services::identity::FakeResolver;
use backend_rust::services::identity::ResolveOutcome;
use backend_rust::services::identity_preview::*;
use common::db_with_user;

fn item(r: &str, isin: &str, mic: &str) -> ItemRequest {
    ItemRequest { client_ref: r.into(), isin: isin.into(), exchange: mic.into() }
}

#[tokio::test]
async fn a_row_with_no_isin_is_an_outcome_not_a_refusal() {
    // Review Focus 1: statements that never printed an ISIN are ordinary, and a file that
    // mixed the two must still preview.
    let (pool, _uid) = db_with_user("resolve-no-isin").await;
    let resolver = FakeResolver::always(ResolveOutcome::NoUniversalId);
    let out = resolve_batch(&pool, &resolver, &[
        item("row-1", "", ""),
        item("row-2", "US0378331005", "XNAS"),
    ]).await.unwrap();
    assert_eq!(out.items.len(), 2);
    assert!(matches!(out.items[0].outcome, ItemOutcome::NoUniversalId));
    assert_eq!(out.items[0].client_ref, "row-1", "order and label round-trip");
    assert_eq!(out.unverified, 2, "nothing resolved");
}

#[tokio::test]
async fn the_table_is_read_before_the_provider() {
    // Review Focus 4, and D6. Seed a live database with one identity row, then ask again:
    // the fake counts its calls, so a request that went out fails this even if the answer
    // happens to match.
    let (pool, uid) = db_with_user("resolve-table-first").await;
    let pid = common::seed_portfolio(&pool, uid, "P", "USD").await;
    let aid = common::seed_asset_identity(
        &pool, pid, "VWCE", "Vanguard", Some("IE00BK5BZW84"), Some("XETR")
    ).await;
    common::seed_identity(&pool, aid, "openfigi", "VWCE.DE", "human").await;

    let resolver = FakeResolver::always(ResolveOutcome::ProviderDown);
    let out = resolve_batch(&pool, &resolver, &[item("row-1", "IE00BK5BZW84", "XETR")])
        .await.unwrap();
    assert_eq!(resolver.calls(), 0, "the table answered; nothing was asked");
    match &out.items[0].outcome {
        ItemOutcome::Resolved { provider_symbol, rule, .. } => {
            assert_eq!(provider_symbol, "VWCE.DE");
            assert_eq!(*rule, "human");
        }
        other => panic!("expected a resolved row, got {other:?}"),
    }
}

#[tokio::test]
async fn a_mixed_batch_keeps_the_rows_that_resolved() {
    // Review Focus 2 and D5: a 429 on one chunk must not discard the other chunk's answers.
    let (pool, _uid) = db_with_user("resolve-mixed").await;
    let resolver = FakeResolver::new(vec![
        (vec!["IE00BK5BZW84"], ResolveOutcome::Resolved {
            provider_symbol: "VWCE.DE".into(), ticker: Some("VWCE".into()),
            name: Some("Vanguard FTSE All-World".into()), security_type: Some("ETF".into()),
        }),
        (vec!["GB00B3X7QG63"], ResolveOutcome::RateLimited { retry_after: None }),
    ]);
    let out = resolve_batch(&pool, &resolver, &[
        item("a", "IE00BK5BZW84", "XETR"),
        item("b", "GB00B3X7QG63", ""),
    ]).await.unwrap();
    assert!(matches!(out.items[0].outcome, ItemOutcome::Resolved { .. }));
    assert!(matches!(out.items[1].outcome, ItemOutcome::RateLimited { .. }));
    assert_eq!((out.resolved, out.unverified), (1, 1));
    assert!(matches!(out.provider_status, ProviderStatus::RateLimited));
}

#[tokio::test]
async fn one_isin_twice_costs_one_job_and_answers_both_rows() {
    // Review Focus 5: two rows naming one instrument are two rows in the file, one question
    // to the provider, and the bucket is charged for the request, not the rows.
    let (pool, _uid) = db_with_user("resolve-dupes").await;
    let resolver = FakeResolver::always(ResolveOutcome::NoUniversalId);
    let out = resolve_batch(&pool, &resolver, &[
        item("r1", "US0378331005", ""),
        item("r2", "US0378331005", ""),
    ]).await.unwrap();
    assert_eq!(out.items.len(), 2, "both rows survive");
    assert_eq!(resolver.calls(), 1, "and the provider was asked once");
}

#[tokio::test]
async fn over_the_cap_is_a_refusal_naming_the_cap() {
    let (pool, _uid) = db_with_user("resolve-cap").await;
    let resolver = FakeResolver::always(ResolveOutcome::NoUniversalId);
    let items: Vec<ItemRequest> = (0..101).map(|i| item(&format!("r{i}"), "", "")).collect();
    match resolve_batch(&pool, &resolver, &items).await {
        Err(BatchError::TooManyItems { given, max }) => {
            assert_eq!((given, max), (101, MAX_ITEMS));
        }
        other => panic!("expected TooManyItems, got {other:?}"),
    }
}

#[tokio::test]
async fn a_junk_venue_is_named_rather_than_stored() {
    // Review Focus 3, and the refusal 1a added: a lowercase MIC used to reach the CHECK and
    // surface as a 500.
    let (pool, _uid) = db_with_user("resolve-mic").await;
    let resolver = FakeResolver::always(ResolveOutcome::NoUniversalId);
    match resolve_batch(&pool, &resolver, &[item("row-9", "US0378331005", "12")]).await {
        Err(BatchError::InvalidExchange { client_ref }) => assert_eq!(client_ref, "row-9"),
        other => panic!("expected InvalidExchange, got {other:?}"),
    }
}

#[tokio::test]
async fn a_database_failure_is_not_an_empty_table() {
    // The table is the required first consult. A read that fails must surface as an error,
    // not degrade to "nothing known": an empty map would discard a `source='human'` row's
    // precedence and report `provider_status: ok` while the read never happened.
    let (pool, _uid) = db_with_user("resolve-db-failure").await;
    sqlx::query("DROP TABLE asset_pricing_identity")
        .execute(&pool)
        .await
        .expect("the test owns this database, so it can break the table");
    let resolver = FakeResolver::always(ResolveOutcome::ProviderDown);
    match resolve_batch(&pool, &resolver, &[item("row-1", "US0378331005", "XNAS")]).await {
        Err(BatchError::Database) => {}
        other => panic!("expected BatchError::Database, got {other:?}"),
    }
}

#[tokio::test]
async fn a_venue_less_row_reuses_a_single_venue_resolution() {
    // The MCP staging path can never state a venue (`ProposalAsset` has no MIC), and a CSV
    // row may leave the column empty. A human's answer for the one venue the table knows is
    // the answer such a row wants: asking the provider again costs a request and returns
    // `Ambiguous`, which writes the asset identity-less.
    let (pool, uid) = db_with_user("resolve-venue-less").await;
    let pid = common::seed_portfolio(&pool, uid, "P", "USD").await;
    let aid = common::seed_asset_identity(
        &pool, pid, "VWCE", "Vanguard", Some("IE00BK5BZW84"), Some("XETR"),
    )
    .await;
    common::seed_identity(&pool, aid, "openfigi", "VWCE.DE", "human").await;

    let resolver = FakeResolver::always(ResolveOutcome::ProviderDown);
    let out = resolve_batch(&pool, &resolver, &[item("row-1", "IE00BK5BZW84", "")])
        .await
        .unwrap();
    assert_eq!(resolver.calls(), 0, "the single known venue answered");
    match &out.items[0].outcome {
        ItemOutcome::Resolved { provider_symbol, rule, .. } => {
            assert_eq!(provider_symbol, "VWCE.DE");
            assert_eq!(*rule, "human");
        }
        other => panic!("expected the table's answer, got {other:?}"),
    }
}

#[tokio::test]
async fn two_venues_with_different_symbols_are_not_collapsed_without_a_venue() {
    // One ISIN at two venues is two listings; with no venue stated, choosing either would
    // be a guess. The provider is asked instead (and here it cannot answer).
    let (pool, uid) = db_with_user("resolve-two-venues").await;
    let pid = common::seed_portfolio(&pool, uid, "P", "USD").await;
    let de = common::seed_asset_identity(
        &pool, pid, "VWCE", "Vanguard DE", Some("IE00BK5BZW84"), Some("XETR"),
    )
    .await;
    common::seed_identity(&pool, de, "openfigi", "VWCE.DE", "human").await;
    let nl = common::seed_asset_identity(
        &pool, pid, "VWCE2", "Vanguard NL", Some("IE00BK5BZW84"), Some("XAMS"),
    )
    .await;
    common::seed_identity(&pool, nl, "openfigi", "VWCE.AS", "human").await;

    let resolver = FakeResolver::always(ResolveOutcome::ProviderDown);
    let out = resolve_batch(&pool, &resolver, &[item("row-1", "IE00BK5BZW84", "")])
        .await
        .unwrap();
    assert_eq!(resolver.calls(), 1, "two listings is a provider question");
    assert!(matches!(out.items[0].outcome, ItemOutcome::ProviderDown));
}
