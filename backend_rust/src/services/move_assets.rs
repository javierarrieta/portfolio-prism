//! Atomic movement and merging of one asset between two portfolios.
//!
//! The portfolios and both assets are locked before identity is evaluated.  A move is
//! deliberately one transaction: a split conflict, an identity conflict, or a database
//! failure must leave both portfolios exactly as they were.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;

use crate::db::DbPool;
use crate::models::Asset;
use crate::schemas::{CollisionSurvivor, MoveAssetRequest, MoveAssetResponse};

#[derive(Debug)]
pub enum MoveError {
    SamePortfolio,
    AmbiguousIdentity(String),
    SplitConflict(String),
    ConcurrentChange(String),
    Retryable,
    Database,
}

impl fmt::Display for MoveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SamePortfolio => f.write_str("source and destination portfolios are the same"),
            Self::AmbiguousIdentity(message) => f.write_str(message),
            Self::SplitConflict(message) => f.write_str(message),
            Self::ConcurrentChange(message) => f.write_str(message),
            Self::Retryable => f.write_str("the move must be retried"),
            Self::Database => f.write_str("database failure during asset move"),
        }
    }
}

impl std::error::Error for MoveError {}

fn map_db_error(error: sqlx::Error) -> MoveError {
    match crate::backup::export::classify(error) {
        crate::backup::export::DbFailure::Lock => MoveError::Retryable,
        _ => MoveError::Database,
    }
}

/// Final-write failures caused by a concurrent writer (a duplicate symbol landing in the
/// destination, or a foreign key to a row that changed) are a concurrent change, not a
/// database failure: answer 409 so the caller retries instead of reporting a 500.
fn map_final_write_error(error: sqlx::Error) -> MoveError {
    if let sqlx::Error::Database(db) = &error
        && matches!(db.code().as_deref(), Some("23503") | Some("23505"))
    {
        return MoveError::ConcurrentChange(
            "a concurrent write changed the assets during the move".into(),
        );
    }
    map_db_error(error)
}

fn normalize_venue(exchange: Option<&str>) -> Result<Option<String>, MoveError> {
    match exchange {
        None => Ok(None),
        Some(raw) => crate::services::identity::normalise_mic(raw)
            .map_err(|_| MoveError::AmbiguousIdentity("stored venue is not a known MIC".into())),
    }
}

fn normalize_symbol(symbol: &str) -> String {
    // Unicode-aware, matching Postgres `upper()` on the `uq_assets_portfolio_symbol`
    // index and the `to_uppercase()` used in `services/assets.rs`. ASCII-only folding
    // would miss non-ASCII collisions (e.g. `ß` vs `SS`) and surface as a misleading
    // 409 from the unique index instead of a clean merge or identity refusal.
    symbol.to_uppercase()
}

fn normalize_isin(isin: Option<&str>) -> Option<String> {
    isin.map(|value| value.trim().to_uppercase())
        .filter(|value| !value.is_empty())
}

fn normalize_currency(currency: &str) -> String {
    currency.trim().to_ascii_uppercase()
}

/// Whether a destination row is considered a possible identity collision.
///
/// The venue check is intentionally applied only to the ISIN branch.  A same-symbol
/// pair with different known venues is still a candidate, but the subsequent collision
/// validation refuses it; two different listings with different symbols remain movable.
fn is_candidate(
    src_symbol: &str,
    src_isin: Option<&str>,
    src_venue: Option<&str>,
    dst: &Asset,
) -> Result<bool, MoveError> {
    let src_venue = normalize_venue(src_venue)?;
    let dst_venue = normalize_venue(dst.exchange.as_deref())?;
    let src_isin = normalize_isin(src_isin);
    let dst_isin = normalize_isin(dst.isin.as_deref());
    // Unicode-aware comparison, matching the Postgres `upper()` index and the
    // `to_uppercase()` used elsewhere in the codebase.
    let symbol_match = src_symbol.to_uppercase() == dst.symbol.to_uppercase();
    let isin_match = match (src_isin.as_deref(), dst_isin.as_deref()) {
        (Some(source), Some(destination)) => source == destination,
        _ => false,
    };
    let venues_incompatible = match (src_venue.as_deref(), dst_venue.as_deref()) {
        (Some(source), Some(destination)) => source != destination,
        _ => false,
    };
    Ok(symbol_match || (isin_match && !venues_incompatible))
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct SplitRow {
    asset_id: i64,
    id: i64,
    quantity: String,
    price: String,
    fee: String,
    date: DateTime<Utc>,
}

fn decimal_equal(left: &str, right: &str, field: &str) -> Result<bool, MoveError> {
    let left = Decimal::from_str(left)
        .map_err(|_| MoveError::SplitConflict(format!("split {field} is not a valid decimal")))?;
    let right = Decimal::from_str(right)
        .map_err(|_| MoveError::SplitConflict(format!("split {field} is not a valid decimal")))?;
    Ok(left == right)
}

fn split_rows_equal(left: &SplitRow, right: &SplitRow) -> Result<bool, MoveError> {
    Ok(left.date == right.date
        && decimal_equal(&left.quantity, &right.quantity, "quantity")?
        && decimal_equal(&left.price, &right.price, "price")?
        && decimal_equal(&left.fee, &right.fee, "fee")?)
}

/// Find duplicate split rows on the same UTC day, retaining the row belonging to the
/// survivor.  A same-day pair with any difference is a conflict, not a merge choice.
fn duplicate_splits(
    rows: Vec<SplitRow>,
    source_id: i64,
    destination_id: i64,
    survivor_id: i64,
) -> Result<Vec<i64>, MoveError> {
    let mut by_day: BTreeMap<NaiveDate, (Vec<SplitRow>, Vec<SplitRow>)> = BTreeMap::new();
    for row in rows {
        let entry = by_day.entry(row.date.date_naive()).or_default();
        if row.asset_id == source_id {
            entry.0.push(row);
        } else if row.asset_id == destination_id {
            entry.1.push(row);
        }
    }

    let mut duplicate_ids = Vec::new();
    for (day, (source_rows, destination_rows)) in by_day {
        if source_rows.is_empty() || destination_rows.is_empty() {
            continue;
        }
        if source_rows.len() != 1 || destination_rows.len() != 1 {
            return Err(MoveError::SplitConflict(format!(
                "multiple split rows for {} on {}",
                if survivor_id == source_id {
                    "source"
                } else {
                    "destination"
                },
                day
            )));
        }
        let source_row = &source_rows[0];
        let destination_row = &destination_rows[0];
        if !split_rows_equal(source_row, destination_row)? {
            return Err(MoveError::SplitConflict(format!(
                "split rows differ on {day}; refusing to choose which split survives"
            )));
        }
        let losing_row = if survivor_id == source_id {
            destination_row
        } else {
            source_row
        };
        duplicate_ids.push(losing_row.id);
    }
    Ok(duplicate_ids)
}

pub async fn move_asset(
    pool: &DbPool,
    user_id: i64,
    source_portfolio_id: i64,
    asset_id: i64,
    request: &MoveAssetRequest,
) -> Result<MoveAssetResponse, MoveError> {
    let destination_portfolio_id = request.destination_portfolio_id;
    if source_portfolio_id == destination_portfolio_id {
        return Err(MoveError::SamePortfolio);
    }

    let mut tx = pool.begin().await.map_err(map_db_error)?;
    let portfolio_ids = [source_portfolio_id, destination_portfolio_id];

    // Lock in a stable order so two opposite-direction moves cannot deadlock on the
    // portfolio rows.  The route authorizes before calling us; after this lock, a
    // missing or reassigned portfolio is a concurrent change, not a new 404.
    let portfolio_rows: Vec<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT id, owner_id FROM portfolios
         WHERE id = ANY($1) ORDER BY id FOR UPDATE",
    )
    .bind(&portfolio_ids[..])
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_error)?;
    if portfolio_rows.len() != 2
        || portfolio_rows
            .iter()
            .any(|(_, owner_id)| *owner_id != Some(user_id))
    {
        return Err(MoveError::ConcurrentChange(
            "a portfolio disappeared or changed owner".into(),
        ));
    }

    let locked_assets = sqlx::query_as::<_, Asset>(
        "SELECT id, portfolio_id, symbol, name, asset_type, sector, currency, isin, exchange
         FROM assets WHERE portfolio_id = ANY($1) ORDER BY id FOR UPDATE",
    )
    .bind(&portfolio_ids[..])
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_error)?;

    let source = locked_assets
        .iter()
        .find(|asset| asset.id == asset_id && asset.portfolio_id == source_portfolio_id)
        .ok_or_else(|| MoveError::ConcurrentChange("source asset changed".into()))?;
    let destination_assets: Vec<&Asset> = locked_assets
        .iter()
        .filter(|asset| asset.portfolio_id == destination_portfolio_id)
        .collect();

    // Resolve every venue before making any candidate decision.  In particular, an
    // unknown venue on an otherwise unrelated destination asset is not silently treated
    // as absent: that would turn a known listing into an apparent empty-venue match.
    let source_venue = normalize_venue(source.exchange.as_deref())?;
    let mut destination_venues = HashMap::new();
    for destination in &destination_assets {
        destination_venues.insert(
            destination.id,
            normalize_venue(destination.exchange.as_deref())?,
        );
    }

    let asset_ids: Vec<i64> = locked_assets.iter().map(|asset| asset.id).collect();
    let identity_rows: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT asset_id, provider, provider_symbol FROM asset_pricing_identity
         WHERE asset_id = ANY($1) ORDER BY asset_id, provider",
    )
    .bind(&asset_ids[..])
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_error)?;
    // Collect provider symbols per asset, keyed by (asset_id, provider). An asset can
    // have one identity row per provider (PK is (asset_id, provider)). The conflict
    // check compares per-provider: for each provider that BOTH assets have, the
    // resolved symbols must match. A provider present on only one side is skipped
    // (the surviving identity is retained and a later sync covers that provider).
    let mut provider_symbols_by_asset: HashMap<i64, HashMap<String, String>> = HashMap::new();
    for (identity_asset_id, provider, provider_symbol) in identity_rows {
        provider_symbols_by_asset
            .entry(identity_asset_id)
            .or_default()
            .insert(provider, provider_symbol);
    }
    // Only the resolved provider symbol is comparable: falling back to the raw
    // `assets.symbol` label would mix dialects, since stored `provider_symbol`s carry a
    // venue suffix (e.g. `VWCE.DE`) while the label does not (`VWCE`). A missing row on
    // either side therefore skips the check rather than refusing a valid merge.
    let resolved_provider_symbols = |asset: &Asset| -> HashMap<String, String> {
        provider_symbols_by_asset.get(&asset.id).cloned().unwrap_or_default()
    };

    let source_isin = normalize_isin(source.isin.as_deref());
    let mut candidates = Vec::new();
    for destination in destination_assets.iter().copied() {
        if is_candidate(
            &source.symbol,
            source.isin.as_deref(),
            source_venue.as_deref(),
            destination,
        )? {
            candidates.push(destination);
        }
    }
    if candidates.len() > 1 {
        return Err(MoveError::AmbiguousIdentity(
            "more than one destination asset matches".into(),
        ));
    }

    let Some(destination) = candidates.first().copied() else {
        // No collision: the survivor choice is irrelevant.  Keep the asset and all of
        // its state, including split_sync, and change only its portfolio_id.
        let result = sqlx::query("UPDATE assets SET portfolio_id = $1 WHERE id = $2")
            .bind(destination_portfolio_id)
            .bind(asset_id)
            .execute(&mut *tx)
            .await
            .map_err(map_final_write_error)?;
        if result.rows_affected() != 1 {
            return Err(MoveError::ConcurrentChange("source asset changed".into()));
        }
        tx.commit().await.map_err(map_db_error)?;
        return Ok(MoveAssetResponse {
            source_portfolio_id,
            destination_portfolio_id,
            surviving_asset_id: asset_id,
            merged: false,
            transactions_reassigned: 0,
            duplicate_splits_removed: 0,
        });
    };

    let destination_venue = destination_venues.get(&destination.id).cloned().flatten();
    if source_venue != destination_venue {
        return Err(MoveError::AmbiguousIdentity(
            "venue conflict between the colliding assets".into(),
        ));
    }

    let destination_isin = normalize_isin(destination.isin.as_deref());
    match (&source_isin, &destination_isin) {
        (Some(source_isin), Some(destination_isin)) if source_isin == destination_isin => {}
        (Some(_), Some(_)) => {
            return Err(MoveError::AmbiguousIdentity(
                "ISIN conflict between the colliding assets".into(),
            ));
        }
        (Some(_), None) | (None, Some(_)) => {
            return Err(MoveError::AmbiguousIdentity(
                "one asset has an ISIN and the other does not".into(),
            ));
        }
        (None, None) => {
            if normalize_symbol(&source.symbol) != normalize_symbol(&destination.symbol) {
                return Err(MoveError::AmbiguousIdentity(
                    "symbols differ and neither asset has an ISIN".into(),
                ));
            }
        }
    }
    if normalize_currency(&source.currency) != normalize_currency(&destination.currency) {
        return Err(MoveError::AmbiguousIdentity(
            "currency conflict between the colliding assets".into(),
        ));
    }
    let source_provider_symbols = resolved_provider_symbols(source);
    let destination_provider_symbols = resolved_provider_symbols(destination);
    // Compare per-provider: for each provider that BOTH assets have an identity row
    // for, the resolved symbols must match. A provider present on only one side is
    // skipped — the surviving identity is retained and a later sync covers that
    // provider. This avoids refusing valid merges when the assets have different
    // provider coverage but agree on the providers they share.
    let provider_conflict = source_provider_symbols
        .iter()
        .any(|(provider, source_symbol)| {
            destination_provider_symbols
                .get(provider)
                .is_some_and(|dest_symbol| dest_symbol != source_symbol)
        });
    if provider_conflict {
        return Err(MoveError::AmbiguousIdentity(
            "provider symbol conflict between the colliding assets".into(),
        ));
    }

    let survivor_source = matches!(
        request
            .collision_survivor
            .unwrap_or(CollisionSurvivor::Destination),
        CollisionSurvivor::Source
    );
    let (survivor, loser) = if survivor_source {
        (source, destination)
    } else {
        (destination, source)
    };

    let split_rows: Vec<SplitRow> = sqlx::query_as::<_, SplitRow>(
        "SELECT asset_id, id, quantity, price, fee, date FROM transactions
         WHERE asset_id = ANY($1) AND upper(btrim(type)) = 'SPLIT'
         ORDER BY asset_id, id FOR UPDATE",
    )
    .bind(&[source.id, destination.id][..])
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_error)?;
    let duplicate_ids = duplicate_splits(split_rows.clone(), source.id, destination.id, survivor.id)?;

    // Capture the survivor's original split IDs before reassignment. After the
    // reassignment UPDATE, all rows carry the survivor's asset_id, so we cannot
    // distinguish the survivor's original rows from the loser's reassigned rows
    // by asset_id alone. This set lets the post-reassignment re-check keep the
    // survivor's row (per design D7) rather than whichever row has the lowest id.
    let survivor_split_ids: std::collections::HashSet<i64> = split_rows
        .iter()
        .filter(|row| row.asset_id == survivor.id)
        .map(|row| row.id)
        .collect();

    if !duplicate_ids.is_empty() {
        let result = sqlx::query("DELETE FROM transactions WHERE id = ANY($1)")
            .bind(&duplicate_ids[..])
            .execute(&mut *tx)
            .await
            .map_err(map_db_error)?;
        if result.rows_affected() != duplicate_ids.len() as u64 {
            return Err(MoveError::ConcurrentChange(
                "a split row changed during the move".into(),
            ));
        }
    }

    // A merge retires the old throttle state on both assets.  A simple reparent above
    // deliberately does not execute this statement.
    sqlx::query("DELETE FROM split_sync WHERE asset_id = ANY($1)")
        .bind(&[source.id, destination.id][..])
        .execute(&mut *tx)
        .await
        .map_err(map_db_error)?;

    let reassigned = sqlx::query("UPDATE transactions SET asset_id = $1 WHERE asset_id = $2")
        .bind(survivor.id)
        .bind(loser.id)
        .execute(&mut *tx)
        .await
        .map_err(map_final_write_error)?
        .rows_affected() as i64;

    // Re-check splits after reassignment: a split inserted into the loser after the
    // split lock above is reassigned without having been duplicate-checked. Any same-day
    // pair still present on the survivor must be identical, or the move aborts.
    // When duplicates exist, keep the survivor's ORIGINAL row (per design D7) and delete
    // the loser's reassigned duplicate, not whichever row happens to have the lowest id.
    let post_rows: Vec<SplitRow> = sqlx::query_as::<_, SplitRow>(
        "SELECT asset_id, id, quantity, price, fee, date FROM transactions
         WHERE asset_id = $1 AND upper(btrim(type)) = 'SPLIT' ORDER BY id FOR UPDATE",
    )
    .bind(survivor.id)
    .fetch_all(&mut *tx)
    .await
    .map_err(map_db_error)?;
    let mut post_by_day: BTreeMap<NaiveDate, Vec<&SplitRow>> = BTreeMap::new();
    for row in &post_rows {
        post_by_day.entry(row.date.date_naive()).or_default().push(row);
    }
    let mut post_duplicate_ids = Vec::new();
    for (day, rows) in post_by_day {
        if rows.len() <= 1 {
            continue;
        }
        // Find the survivor's original row in this day's group. If none exists
        // (both rows came from the loser via concurrent insert), keep the lowest id.
        let survivor_row = rows
            .iter()
            .find(|row| survivor_split_ids.contains(&row.id));
        let keeper = survivor_row.copied().unwrap_or(rows[0]);
        for other in rows.iter().filter(|row| row.id != keeper.id) {
            if !split_rows_equal(keeper, other)? {
                return Err(MoveError::ConcurrentChange(format!(
                    "a split inserted during the move differs on {day}; refusing to choose which split survives"
                )));
            }
            post_duplicate_ids.push(other.id);
        }
    }
    if !post_duplicate_ids.is_empty() {
        let result = sqlx::query("DELETE FROM transactions WHERE id = ANY($1)")
            .bind(&post_duplicate_ids[..])
            .execute(&mut *tx)
            .await
            .map_err(map_final_write_error)?;
        if result.rows_affected() != post_duplicate_ids.len() as u64 {
            return Err(MoveError::ConcurrentChange(
                "a split row changed during the move".into(),
            ));
        }
    }

    let deleted = sqlx::query("DELETE FROM assets WHERE id = $1")
        .bind(loser.id)
        .execute(&mut *tx)
        .await
        .map_err(map_final_write_error)?;
    if deleted.rows_affected() != 1 {
        return Err(MoveError::ConcurrentChange("losing asset changed".into()));
    }

    if survivor_source {
        let moved = sqlx::query("UPDATE assets SET portfolio_id = $1 WHERE id = $2")
            .bind(destination_portfolio_id)
            .bind(survivor.id)
            .execute(&mut *tx)
            .await
            .map_err(map_final_write_error)?;
        if moved.rows_affected() != 1 {
            return Err(MoveError::ConcurrentChange(
                "surviving asset changed".into(),
            ));
        }
    }

    tx.commit().await.map_err(map_db_error)?;
    Ok(MoveAssetResponse {
        source_portfolio_id,
        destination_portfolio_id,
        surviving_asset_id: survivor.id,
        merged: true,
        transactions_reassigned: reassigned,
        duplicate_splits_removed: (duplicate_ids.len() + post_duplicate_ids.len()) as i64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(id: i64, symbol: &str, isin: Option<&str>, exchange: Option<&str>) -> Asset {
        Asset {
            id,
            portfolio_id: if id == 1 { 1 } else { 2 },
            symbol: symbol.into(),
            name: symbol.into(),
            asset_type: "STOCK".into(),
            sector: None,
            currency: "USD".into(),
            isin: isin.map(str::to_string),
            exchange: exchange.map(str::to_string),
        }
    }

    #[test]
    fn candidate_matrix_covers_symbol_isin_and_venue_combinations() {
        let same = asset(2, "vti", Some("us922908765"), Some("XNYS"));
        assert!(is_candidate("VTI", Some("us922908765"), Some("XNYS"), &same).unwrap());
        assert!(is_candidate("VTI", None, Some("XNYS"), &same).unwrap());
        assert!(is_candidate("OTHER", Some("us922908765"), Some("XNYS"), &same).unwrap());
        assert!(!is_candidate("OTHER", Some("us922908765"), Some("XETR"), &same).unwrap());
        assert!(!is_candidate("OTHER", None, Some("XNYS"), &same).unwrap());
        assert!(is_candidate("VTI", None, Some("XETR"), &same).unwrap());
        assert!(is_candidate("OTHER", Some("us922908765"), None, &same).unwrap());
        assert!(!is_candidate("OTHER", Some("different"), Some("XNYS"), &same).unwrap());
    }

    #[test]
    fn unicode_case_folding_matches_postgres_upper() {
        // Postgres upper() is Unicode-aware; the DB index uq_assets_portfolio_symbol
        // keys on upper(symbol). ASCII-only folding would miss non-ASCII collisions.
        let dst = asset(2, "STRASSE", None, None);
        // ß uppercases to SS in Unicode; ASCII-only folding would not match.
        assert!(is_candidate("straße", None, None, &dst).unwrap());
        // Ä vs ä — Unicode-aware case folding.
        let dst2 = asset(2, "MÜNCHEN", None, None);
        assert!(is_candidate("münchen", None, None, &dst2).unwrap());
    }

    #[test]
    fn split_numbers_compare_numerically_not_as_strings() {
        assert!(decimal_equal("100", "100.0", "quantity").unwrap());
        assert!(!decimal_equal("100", "101", "quantity").unwrap());
    }
}
