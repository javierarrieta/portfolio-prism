mod common;

use backend_rust::db::DbPool;
use backend_rust::engines::tax_engine::TaxLotEngine;
use backend_rust::models::Transaction;
use backend_rust::schemas::{CollisionSurvivor, MoveAssetRequest};
use backend_rust::services::move_assets::{MoveError, move_asset};
use common::{
    db_with_user, offline_pricing_service, seed_asset, seed_asset_currency, seed_asset_identity,
    seed_identity, seed_portfolio, seed_split_sync, seed_transaction, seed_transaction_at,
};

fn req(
    destination_portfolio_id: i64,
    collision_survivor: Option<CollisionSurvivor>,
) -> MoveAssetRequest {
    MoveAssetRequest {
        destination_portfolio_id,
        collision_survivor,
    }
}

async fn portfolio_of(pool: &DbPool, asset_id: i64) -> i64 {
    sqlx::query_scalar("SELECT portfolio_id FROM assets WHERE id = $1")
        .bind(asset_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn counts(pool: &DbPool) -> (i64, i64, i64) {
    let assets = sqlx::query_scalar("SELECT COUNT(*) FROM assets")
        .fetch_one(pool)
        .await
        .unwrap();
    let txs = sqlx::query_scalar("SELECT COUNT(*) FROM transactions")
        .fetch_one(pool)
        .await
        .unwrap();
    let sync = sqlx::query_scalar("SELECT COUNT(*) FROM split_sync")
        .fetch_one(pool)
        .await
        .unwrap();
    (assets, txs, sync)
}

#[tokio::test]
async fn a_simple_reparent_preserves_asset_transactions_and_state() {
    let (pool, user) = db_with_user("move_reparent").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let aid = seed_asset(&pool, p1, "VTI", "Vanguard").await;
    let tx = seed_transaction(&pool, aid, "BUY", 10.0, 100.0, 0.0).await;
    seed_split_sync(&pool, aid).await;
    let before: (i64, i64, String) =
        sqlx::query_as("SELECT id, provenance_portfolio_id, type FROM transactions WHERE id = $1")
            .bind(tx)
            .fetch_one(&pool)
            .await
            .unwrap();
    let out = move_asset(&pool, user, p1, aid, &req(p2, None))
        .await
        .unwrap();
    assert!(!out.merged);
    assert_eq!(out.surviving_asset_id, aid);
    assert_eq!(out.transactions_reassigned, 0);
    assert_eq!(portfolio_of(&pool, aid).await, p2);
    let after: (i64, i64, String) =
        sqlx::query_as("SELECT id, provenance_portfolio_id, type FROM transactions WHERE id = $1")
            .bind(tx)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(after, before);
    let sync: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM split_sync WHERE asset_id = $1")
        .bind(aid)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(sync, 1, "simple reparent keeps the throttle row");
}

#[tokio::test]
async fn destination_and_source_survivor_merges_remove_the_losing_asset_and_preserve_provenance() {
    for survivor_source in [false, true] {
        let (pool, user) = db_with_user(if survivor_source {
            "move_src_survivor"
        } else {
            "move_dst_survivor"
        })
        .await;
        let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
        let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
        let src = seed_asset(&pool, p1, "VTI", "Vanguard").await;
        let dst = seed_asset(&pool, p2, "VTI", "Vanguard").await;
        let src_tx = seed_transaction(&pool, src, "BUY", 10.0, 100.0, 0.0).await;
        let _dst_tx = seed_transaction(&pool, dst, "BUY", 5.0, 120.0, 0.0).await;
        seed_split_sync(&pool, src).await;
        seed_split_sync(&pool, dst).await;
        let request = req(p2, survivor_source.then_some(CollisionSurvivor::Source));
        let out = move_asset(&pool, user, p1, src, &request).await.unwrap();
        let (survivor, loser) = if survivor_source {
            (src, dst)
        } else {
            (dst, src)
        };
        assert!(out.merged);
        assert_eq!(out.surviving_asset_id, survivor);
        assert_eq!(out.transactions_reassigned, 1);
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM assets WHERE id = $1")
                .bind(loser)
                .fetch_one(&pool)
                .await
                .unwrap(),
            0
        );
        assert_eq!(portfolio_of(&pool, survivor).await, p2);
        let (asset_id, prov): (i64, i64) = sqlx::query_as(
            "SELECT asset_id, provenance_portfolio_id FROM transactions WHERE id = $1",
        )
        .bind(src_tx)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((asset_id, prov), (survivor, p1));
        let sync: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM split_sync WHERE asset_id = ANY($1)")
                .bind(&[src, dst][..])
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(sync, 0, "a merge deletes both split-sync rows");
    }
}

#[tokio::test]
async fn identical_splits_collapse_and_non_identical_splits_roll_back() {
    let (pool, user) = db_with_user("move_split_dup").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset(&pool, p1, "VTI", "Vanguard").await;
    let dst = seed_asset(&pool, p2, "VTI", "Vanguard").await;
    let loser_split =
        seed_transaction_at(&pool, src, "SPLIT", 2.0, 1.0, 0.0, "2024-06-01T00:00:00Z").await;
    let winner_split =
        seed_transaction_at(&pool, dst, "SPLIT", 2.0, 1.0, 0.0, "2024-06-01T00:00:00Z").await;
    let out = move_asset(&pool, user, p1, src, &req(p2, None))
        .await
        .unwrap();
    assert_eq!(out.duplicate_splits_removed, 1);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM transactions WHERE id = $1")
            .bind(loser_split)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    let kept: (i64, i64) =
        sqlx::query_as("SELECT id, provenance_portfolio_id FROM transactions WHERE id = $1")
            .bind(winner_split)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(kept, (winner_split, p2));

    let (pool, user) = db_with_user("move_split_conflict").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset(&pool, p1, "VTI", "Vanguard").await;
    let dst = seed_asset(&pool, p2, "VTI", "Vanguard").await;
    seed_transaction_at(&pool, src, "SPLIT", 2.0, 1.0, 0.0, "2024-06-01T00:00:00Z").await;
    seed_transaction_at(&pool, dst, "SPLIT", 3.0, 1.0, 0.0, "2024-06-01T00:00:00Z").await;
    let before = counts(&pool).await;
    let err = move_asset(&pool, user, p1, src, &req(p2, None))
        .await
        .unwrap_err();
    assert!(matches!(err, MoveError::SplitConflict(_)));
    assert_eq!(counts(&pool).await, before);
    assert_eq!(
        (
            portfolio_of(&pool, src).await,
            portfolio_of(&pool, dst).await
        ),
        (p1, p2)
    );
}

#[tokio::test]
async fn currency_provider_venue_and_multiple_candidate_conflicts_refuse_without_changes() {
    let (pool, user) = db_with_user("move_identity_conflict").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset(&pool, p1, "VTI", "Vanguard").await;
    let dst = seed_asset_currency(&pool, p2, "VTI", "Vanguard", "EUR").await;
    let before = counts(&pool).await;
    assert!(matches!(
        move_asset(&pool, user, p1, src, &req(p2, None))
            .await
            .unwrap_err(),
        MoveError::AmbiguousIdentity(_)
    ));
    assert_eq!(counts(&pool).await, before);

    sqlx::query("UPDATE assets SET currency = 'USD', exchange = 'ZZZZZ' WHERE id = $1")
        .bind(dst)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        move_asset(&pool, user, p1, src, &req(p2, None))
            .await
            .unwrap_err(),
        MoveError::AmbiguousIdentity(_)
    ));
}

#[tokio::test]
async fn merge_pools_lots_so_a_destination_sell_rematches_a_losing_buy() {
    let (pool, user) = db_with_user("move_merge_pnl").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset(&pool, p1, "VTI", "Vanguard").await;
    let dst = seed_asset(&pool, p2, "VTI", "Vanguard").await;
    let _src_buy =
        seed_transaction_at(&pool, src, "BUY", 10.0, 10.0, 0.0, "2023-12-01T00:00:00Z").await;
    let _src_sell =
        seed_transaction_at(&pool, src, "SELL", 5.0, 30.0, 0.0, "2024-06-01T00:00:00Z").await;
    let _dst_buy =
        seed_transaction_at(&pool, dst, "BUY", 10.0, 20.0, 0.0, "2024-01-01T00:00:00Z").await;
    let dst_sell =
        seed_transaction_at(&pool, dst, "SELL", 5.0, 30.0, 0.0, "2024-06-01T00:00:00Z").await;
    let svc = offline_pricing_service();
    let txs_before: Vec<Transaction> = sqlx::query_as(
        "SELECT t.id, t.asset_id, t.type, t.quantity, t.price, t.fee, t.date, t.provenance_portfolio_id, p.name AS provenance_portfolio_name FROM transactions t JOIN portfolios p ON p.id = t.provenance_portfolio_id WHERE t.asset_id = $1 ORDER BY t.date, t.id"
    ).bind(dst).fetch_all(&pool).await.unwrap();
    let before =
        TaxLotEngine::sell_breakdown(dst_sell, &txs_before, "USD", "USD", &svc, "FIFO", 30, &pool)
            .await
            .unwrap()
            .unwrap();
    move_asset(&pool, user, p1, src, &req(p2, None))
        .await
        .unwrap();
    let txs_after: Vec<Transaction> = sqlx::query_as(
        "SELECT t.id, t.asset_id, t.type, t.quantity, t.price, t.fee, t.date, t.provenance_portfolio_id, p.name AS provenance_portfolio_name FROM transactions t JOIN portfolios p ON p.id = t.provenance_portfolio_id WHERE t.asset_id = $1 ORDER BY t.date, t.id"
    ).bind(dst).fetch_all(&pool).await.unwrap();
    let after =
        TaxLotEngine::sell_breakdown(dst_sell, &txs_after, "USD", "USD", &svc, "FIFO", 30, &pool)
            .await
            .unwrap()
            .unwrap();
    assert_eq!(before.matches[0].buy_transaction_id, _dst_buy);
    assert_eq!(after.matches[0].buy_transaction_id, _src_buy);
    assert_ne!(before.realized_pnl, after.realized_pnl);
}

#[tokio::test]
async fn same_portfolio_is_refused_before_any_mutation() {
    let (pool, user) = db_with_user("move_same_portfolio").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let aid = seed_asset(&pool, p1, "VTI", "Vanguard").await;
    let before = counts(&pool).await;
    assert!(matches!(
        move_asset(&pool, user, p1, aid, &req(p1, None))
            .await
            .unwrap_err(),
        MoveError::SamePortfolio
    ));
    assert_eq!(counts(&pool).await, before);
}

#[tokio::test]
async fn different_listings_with_different_symbols_and_venues_can_reparent() {
    let (pool, user) = db_with_user("move_distinct_listings").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset_identity(
        &pool,
        p1,
        "VTI",
        "Vanguard",
        Some("US922908765"),
        Some("XNYS"),
    )
    .await;
    let _dst = seed_asset_identity(
        &pool,
        p2,
        "VGT",
        "Vanguard Growth",
        Some("US922908765"),
        Some("XETR"),
    )
    .await;
    let out = move_asset(&pool, user, p1, src, &req(p2, None))
        .await
        .unwrap();
    assert!(!out.merged);
    assert_eq!(portfolio_of(&pool, src).await, p2);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM assets")
            .fetch_one(&pool)
            .await
            .unwrap(),
        2
    );
}

#[tokio::test]
async fn same_symbol_with_different_known_venues_is_not_merged() {
    let (pool, user) = db_with_user("move_venue_conflict").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset_identity(&pool, p1, "VTI", "Vanguard", None, Some("XNYS")).await;
    let _dst = seed_asset_identity(&pool, p2, "VTI", "Vanguard", None, Some("XETR")).await;
    let before = counts(&pool).await;
    assert!(matches!(
        move_asset(&pool, user, p1, src, &req(p2, None))
            .await
            .unwrap_err(),
        MoveError::AmbiguousIdentity(_)
    ));
    assert_eq!(counts(&pool).await, before);
}

#[tokio::test]
async fn provider_symbol_conflict_and_multiple_isin_candidates_refuse() {
    let (pool, user) = db_with_user("move_provider_conflict").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset(&pool, p1, "VTI", "Vanguard").await;
    let dst = seed_asset(&pool, p2, "VTI", "Vanguard").await;
    seed_identity(&pool, src, "yahoo", "VTI", "human").await;
    seed_identity(&pool, dst, "yahoo", "VTI.OTHER", "human").await;
    let before = counts(&pool).await;
    assert!(matches!(
        move_asset(&pool, user, p1, src, &req(p2, None))
            .await
            .unwrap_err(),
        MoveError::AmbiguousIdentity(_)
    ));
    assert_eq!(counts(&pool).await, before);

    let (pool, user) = db_with_user("move_multiple_candidates").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset_identity(&pool, p1, "VTI", "Vanguard", Some("US922908765"), None).await;
    seed_asset_identity(
        &pool,
        p2,
        "VGT",
        "Vanguard Growth",
        Some("US922908765"),
        None,
    )
    .await;
    seed_asset_identity(
        &pool,
        p2,
        "VOO",
        "Vanguard S&P 500",
        Some("US922908765"),
        None,
    )
    .await;
    let before = counts(&pool).await;
    assert!(matches!(
        move_asset(&pool, user, p1, src, &req(p2, None))
            .await
            .unwrap_err(),
        MoveError::AmbiguousIdentity(_)
    ));
    assert_eq!(counts(&pool).await, before);
}

#[tokio::test]
async fn one_sided_identity_row_does_not_block_a_non_us_merge() {
    // The resolved side carries a Yahoo-dialect symbol (`VWCE.DE`); the other side has
    // no identity row at all. Comparing the resolved symbol against the raw label
    // fallback would refuse this merge, so the check only runs when both sides resolve.
    let (pool, user) = db_with_user("move_one_sided_identity").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset_identity(&pool, p1, "VWCE", "Vanguard", None, Some("XETR")).await;
    let dst = seed_asset_identity(&pool, p2, "VWCE", "Vanguard", None, Some("XETR")).await;
    seed_identity(&pool, dst, "yahoo", "VWCE.DE", "human").await;
    let out = move_asset(&pool, user, p1, src, &req(p2, None))
        .await
        .unwrap();
    assert!(out.merged);
    assert_eq!(out.surviving_asset_id, dst);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM assets WHERE id = $1")
            .bind(src)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn source_survivor_keeps_its_split_and_numeric_duplicates_collapse() {
    let (pool, user) = db_with_user("move_source_split").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset(&pool, p1, "VTI", "Vanguard").await;
    let dst = seed_asset(&pool, p2, "VTI", "Vanguard").await;
    let src_split =
        seed_transaction_at(&pool, src, "SPLIT", 2.0, 1.0, 0.0, "2024-06-01T00:00:00Z").await;
    let dst_split =
        seed_transaction_at(&pool, dst, "SPLIT", 2.0, 1.0, 0.0, "2024-06-01T00:00:00Z").await;
    sqlx::query("UPDATE transactions SET quantity = '2', price = '1', fee = '0' WHERE id = $1")
        .bind(dst_split)
        .execute(&pool)
        .await
        .unwrap();
    seed_split_sync(&pool, src).await;
    seed_split_sync(&pool, dst).await;
    let out = move_asset(
        &pool,
        user,
        p1,
        src,
        &req(p2, Some(CollisionSurvivor::Source)),
    )
    .await
    .unwrap();
    assert!(out.merged);
    assert_eq!(out.surviving_asset_id, src);
    assert_eq!(out.duplicate_splits_removed, 1);
    assert_eq!(portfolio_of(&pool, src).await, p2);
    let kept: (i64, i64) =
        sqlx::query_as("SELECT asset_id, provenance_portfolio_id FROM transactions WHERE id = $1")
            .bind(src_split)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(kept, (src, p1));
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM transactions WHERE id = $1")
            .bind(dst_split)
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM split_sync")
            .fetch_one(&pool)
            .await
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn one_sided_split_moves_without_becoming_a_duplicate() {
    let (pool, user) = db_with_user("move_one_sided_split").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset(&pool, p1, "VTI", "Vanguard").await;
    let dst = seed_asset(&pool, p2, "VTI", "Vanguard").await;
    let split =
        seed_transaction_at(&pool, src, "SPLIT", 2.0, 1.0, 0.0, "2024-06-01T00:00:00Z").await;
    let out = move_asset(&pool, user, p1, src, &req(p2, None))
        .await
        .unwrap();
    assert_eq!(out.transactions_reassigned, 1);
    assert_eq!(out.duplicate_splits_removed, 0);
    let moved: (i64, i64) =
        sqlx::query_as("SELECT asset_id, provenance_portfolio_id FROM transactions WHERE id = $1")
            .bind(split)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(moved, (dst, p1));
}

#[tokio::test]
async fn different_same_day_split_timestamps_roll_back() {
    let (pool, user) = db_with_user("move_split_timestamp").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset(&pool, p1, "VTI", "Vanguard").await;
    let _dst = seed_asset(&pool, p2, "VTI", "Vanguard").await;
    seed_transaction_at(&pool, src, "SPLIT", 2.0, 1.0, 0.0, "2024-06-01T00:00:00Z").await;
    seed_transaction_at(&pool, _dst, "SPLIT", 2.0, 1.0, 0.0, "2024-06-01T01:00:00Z").await;
    let before = counts(&pool).await;
    assert!(matches!(
        move_asset(&pool, user, p1, src, &req(p2, None))
            .await
            .unwrap_err(),
        MoveError::SplitConflict(_)
    ));
    assert_eq!(counts(&pool).await, before);
}

#[tokio::test]
async fn no_collision_cross_currency_reparent_does_not_rewrite_transactions() {
    let (pool, user) = db_with_user("move_cross_currency_reparent").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "EUR").await;
    let src = seed_asset_currency(&pool, p1, "VTI", "Vanguard", "USD").await;
    let _dst = seed_asset(&pool, p2, "VGT", "Vanguard Growth").await;
    let tx = seed_transaction_at(&pool, src, "BUY", 10.0, 100.0, 1.5, "2024-01-02T03:04:05Z").await;
    let before: (String, String, String, chrono::DateTime<chrono::Utc>, i64) = sqlx::query_as(
        "SELECT quantity, price, fee, date, provenance_portfolio_id FROM transactions WHERE id = $1"
    ).bind(tx).fetch_one(&pool).await.unwrap();
    let out = move_asset(&pool, user, p1, src, &req(p2, None))
        .await
        .unwrap();
    assert!(!out.merged);
    assert_eq!(portfolio_of(&pool, src).await, p2);
    let after: (String, String, String, chrono::DateTime<chrono::Utc>, i64) = sqlx::query_as(
        "SELECT quantity, price, fee, date, provenance_portfolio_id FROM transactions WHERE id = $1"
    ).bind(tx).fetch_one(&pool).await.unwrap();
    assert_eq!(after, before);
}

#[tokio::test]
async fn provider_symbol_comparison_is_per_provider_not_set_equality() {
    // Source has identity rows for two providers; destination has only one.
    // The shared provider's symbols match, so the merge should succeed.
    // The previous set-equality comparison would have refused this.
    let (pool, user) = db_with_user("move_provider_per_provider").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset(&pool, p1, "VTI", "Vanguard").await;
    let dst = seed_asset(&pool, p2, "VTI", "Vanguard").await;

    // Source: openfigi + yahoo
    seed_identity(&pool, src, "openfigi", "VTI.US", "isin+venue").await;
    seed_identity(&pool, src, "yahoo", "VTI", "human").await;
    // Destination: only openfigi, same symbol
    seed_identity(&pool, dst, "openfigi", "VTI.US", "isin+venue").await;

    let out = move_asset(&pool, user, p1, src, &req(p2, None))
        .await
        .unwrap();
    assert!(out.merged);
    assert_eq!(portfolio_of(&pool, dst).await, p2);
}

#[tokio::test]
async fn provider_symbol_conflict_on_shared_provider_refuses_merge() {
    // Both assets have openfigi identity rows but with different symbols.
    let (pool, user) = db_with_user("move_provider_conflict_shared").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset(&pool, p1, "VTI", "Vanguard").await;
    let dst = seed_asset(&pool, p2, "VTI", "Vanguard").await;

    seed_identity(&pool, src, "openfigi", "VTI.US", "isin+venue").await;
    seed_identity(&pool, dst, "openfigi", "VGT.US", "isin+venue").await;

    let err = move_asset(&pool, user, p1, src, &req(p2, None))
        .await
        .unwrap_err();
    assert!(matches!(err, MoveError::AmbiguousIdentity(_)));
}

#[tokio::test]
async fn provider_present_on_only_one_side_is_skipped() {
    // Source has yahoo identity, destination has none. No shared provider,
    // so no conflict — the merge should succeed.
    let (pool, user) = db_with_user("move_provider_one_sided").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset(&pool, p1, "VTI", "Vanguard").await;
    let dst = seed_asset(&pool, p2, "VTI", "Vanguard").await;

    seed_identity(&pool, src, "yahoo", "VTI", "human").await;
    // Destination has no identity rows at all.

    let out = move_asset(&pool, user, p1, src, &req(p2, None))
        .await
        .unwrap();
    assert!(out.merged);
}
