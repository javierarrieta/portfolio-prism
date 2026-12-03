//! One-shot repair for assets that predate the resolver (§13.1, O6).
//!
//! Resolution happens **on write**, so every asset stored before the resolver existed has no
//! `asset_pricing_identity` row and is priced by whatever label its statement carried. The
//! documented recovery path does not close that gap either: a bundle deliberately carries no
//! identity, so a restore reproduces the same unresolved row. Without this command, slice 1a
//! only ever helps rows created after it.
//!
//! It is a flag on the existing binary rather than a separate program (`main.rs`), because
//! the operator runs it on a pod that holds `DATABASE_URL` and no OIDC configuration — so it
//! exits before Rocket's configuration is read, exactly as `--print-openapi` does.

use crate::db::DbPool;
use crate::services::assets::{Resolution, upsert_identity};
use crate::services::identity::{IdentityResolver, ResolveOutcome, ResolveQuery, normalise_mic};

/// What one run found, per row of §7's taxonomy, plus the population this command cannot
/// reach at all.
///
/// `unknown` folds `UnknownSymbol` and `NoUniversalId` together: both mean "the provider has
/// nothing to map this to", the operator's action is the same (look at the symbol), and the
/// printed per-row label still tells the two apart. `no_isin` is counted separately because
/// it is not an outcome of a resolution — those assets are never asked about.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RepairReport {
    pub resolved: usize,
    pub ambiguous: usize,
    pub unknown: usize,
    pub down: usize,
    pub rate_limited: usize,
    pub no_isin: usize,
}

/// How many rows one resolve request and one commit cover.
///
/// It does **not** decide how many jobs a single HTTP request carries:
/// [`crate::services::identity::OpenFigiResolver::resolve_many`] re-chunks to the adapter's own
/// limit (10 anonymous, 100 with a key), and the trait gives no way to ask it. What it bounds
/// is the write: a failure part-way through a run loses one chunk of identity rows, not the
/// whole run — and a rate-limited answer in one chunk cannot roll back a chunk that resolved.
const CHUNK: usize = 100;

/// An asset with an ISIN and no identity row — the population this command exists for.
#[derive(sqlx::FromRow)]
struct UnresolvedAsset {
    id: i64,
    symbol: String,
    isin: String,
    exchange: Option<String>,
}

/// Resolve every asset that has an ISIN and no identity row, printing what it found.
///
/// `apply` is the difference between the dry run and the write. Ambiguous rows are never
/// written, either way: choosing one of several listings is a human decision, and a script
/// that guesses is the exact failure this design removes. `RateLimited`/`ProviderDown` skip
/// their rows for the same reason a resolution failure never fails a write (§7) — a repair run
/// is re-runnable, so the cost of a provider outage is "run it again", not "lost work".
///
/// An asset that already has a row is **not** re-resolved: the query filters it out. A stored
/// identity is a resolution somebody made, and whether it should be refreshed is a different
/// question (§O9) from whether it exists.
///
/// A database failure is the only error — "nothing resolved" is a report, not a failure — and
/// it is returned rather than counted, so the caller can exit non-zero and an operator does
/// not read an empty table as a clean run.
pub async fn reresolve_identity(
    pool: &DbPool,
    resolver: &dyn IdentityResolver,
    apply: bool,
) -> anyhow::Result<RepairReport> {
    // Runtime SQL, matching `assets::upsert_identity`: the shapes here are this command's own
    // (a row it resolves, a count it reports) and not a model anything else reads.
    let candidates: Vec<UnresolvedAsset> = sqlx::query_as(
        "SELECT a.id, a.symbol, a.isin, a.exchange FROM assets a
          WHERE a.isin IS NOT NULL
            AND trim(a.isin) <> ''
            AND NOT EXISTS (SELECT 1 FROM asset_pricing_identity i WHERE i.asset_id = a.id)
          ORDER BY a.id",
    )
    .fetch_all(pool)
    .await?;

    // The CSV-imported population: no ISIN, so no resolver has anything to answer from and
    // §5.4's label fallback is what keeps them pricing. Printed because the operator's only
    // other way to learn the limit is to discover it later, one unpriceable asset at a time.
    let no_isin: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM assets a
          WHERE (a.isin IS NULL OR trim(a.isin) = '')
            AND NOT EXISTS (SELECT 1 FROM asset_pricing_identity i WHERE i.asset_id = a.id)",
    )
    .fetch_one(pool)
    .await?;

    let mut report = RepairReport {
        no_isin: no_isin as usize,
        ..Default::default()
    };

    println!(
        "{:<12} {:<14} {:<8} {:<14} provider_symbol",
        "symbol", "isin", "exchange", "outcome"
    );

    for chunk in candidates.chunks(CHUNK) {
        // The stored venue is normalised here because the column only constrains its case: a
        // hand-edited, restored or older-build value can be a string no MIC table knows.
        // `ResolveQuery`'s contract is that `mic` is already normalised, and `outcome_for`
        // reads an unrecognised one as "no venue stated" — so passing the raw value would have
        // the match ignore the venue while `source` below still claimed it selected the
        // listing. The same gate the create path applies (`api_routes::transactions`).
        let mics: Vec<Option<String>> = chunk
            .iter()
            .map(|asset| {
                asset
                    .exchange
                    .as_deref()
                    .and_then(|mic| normalise_mic(mic).ok().flatten())
            })
            .collect();
        let queries: Vec<ResolveQuery<'_>> = chunk
            .iter()
            .zip(&mics)
            .map(|(asset, mic)| ResolveQuery {
                isin: &asset.isin,
                mic: mic.as_deref(),
            })
            .collect();
        let outcomes = resolver.resolve_many(&queries).await;
        debug_assert_eq!(
            outcomes.len(),
            chunk.len(),
            "one outcome per query, order preserved"
        );

        let mut resolved = Vec::new();
        for ((asset, mic), outcome) in chunk.iter().zip(&mics).zip(outcomes) {
            print_row(asset, &outcome);
            match outcome {
                ResolveOutcome::Resolved {
                    provider_symbol, ..
                } => {
                    report.resolved += 1;
                    resolved.push((
                        asset.id,
                        Resolution {
                            provider: resolver.provider().to_string(),
                            provider_symbol,
                            // The same rule both write paths apply: a venue that was known and
                            // therefore used to select the listing is part of what the row
                            // means. A venue that is not a MIC was not used, so the row says
                            // `isin-unique` rather than claiming a selection nobody made.
                            source: if mic.is_some() {
                                "isin+venue"
                            } else {
                                "isin-unique"
                            },
                        },
                    ));
                }
                ResolveOutcome::Ambiguous(_) => report.ambiguous += 1,
                ResolveOutcome::NoUniversalId | ResolveOutcome::UnknownSymbol => {
                    report.unknown += 1
                }
                ResolveOutcome::ProviderDown => report.down += 1,
                ResolveOutcome::RateLimited { .. } => report.rate_limited += 1,
            }
        }

        if apply && !resolved.is_empty() {
            // One transaction per chunk, so a failure mid-run keeps the chunks before it.
            let mut tx = pool.begin().await?;
            for (asset_id, identity) in &resolved {
                upsert_identity(&mut tx, *asset_id, identity).await.map_err(|e| {
                    anyhow::anyhow!("identity row refused for asset {asset_id}: {e:?}")
                })?;
            }
            tx.commit().await?;
        }
    }

    report.print_summary(apply);
    Ok(report)
}

/// One row of the table the command prints. This output *is* the dry run's product, so it is
/// the command's job rather than the caller's: the report is for tests and for the exit code.
fn print_row(asset: &UnresolvedAsset, outcome: &ResolveOutcome) {
    let (label, provider_symbol) = match outcome {
        ResolveOutcome::Resolved {
            provider_symbol, ..
        } => ("resolved", provider_symbol.as_str()),
        ResolveOutcome::Ambiguous(_) => ("ambiguous", ""),
        ResolveOutcome::NoUniversalId => ("no-universal-id", ""),
        ResolveOutcome::UnknownSymbol => ("unknown", ""),
        ResolveOutcome::ProviderDown => ("provider-down", ""),
        ResolveOutcome::RateLimited { .. } => ("rate-limited", ""),
    };
    println!(
        "{:<12} {:<14} {:<8} {:<14} {}",
        asset.symbol,
        asset.isin,
        asset.exchange.as_deref().unwrap_or("-"),
        label,
        provider_symbol
    );

    // The candidates are the whole message for an ambiguous row: whoever runs `--apply` needs
    // to see the listings that were on offer, not just that there were several.
    if let ResolveOutcome::Ambiguous(candidates) = outcome {
        for candidate in candidates {
            println!(
                "{:<12} {:<14} {:<8} candidate: {:<14} {}",
                "", "", "", candidate.provider_symbol, candidate.exch_code
            );
        }
    }
}

impl RepairReport {
    fn print_summary(&self, apply: bool) {
        println!();
        println!(
            "resolved {}  ambiguous {}  unknown {}  provider-down {}  rate-limited {}",
            self.resolved, self.ambiguous, self.unknown, self.down, self.rate_limited
        );
        println!(
            "no isin (not repairable by this command, priced by label): {}",
            self.no_isin
        );
        if self.ambiguous > 0 {
            println!("ambiguous rows are left alone; choosing a listing is a human decision");
        }
        if apply {
            println!("applied: {} identity row(s) written", self.resolved);
        } else {
            println!("dry run: nothing written. Re-run with --apply to write the resolved rows");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_db;

    /// The `ON CONFLICT … DO UPDATE` arm of [`upsert_identity`], which the write paths cannot
    /// reach: they insert an identity for an asset they are creating in the same transaction,
    /// so a second write for the same asset and provider only happens to a caller that writes
    /// an identity twice. The repair command is that caller, so the arm is pinned here.
    #[tokio::test]
    async fn a_second_identity_write_updates_the_row_instead_of_failing() {
        let pool = test_db::test_pool(&test_db::next_caller("repair_upsert")).await;
        let user: i64 = sqlx::query_scalar(
            "INSERT INTO users (issuer, subj, created_at)
             VALUES ('https://auth.test', 'repair', now()) RETURNING id",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        let portfolio: i64 = sqlx::query_scalar(
            "INSERT INTO portfolios (name, currency, base_currency, owner_id)
             VALUES ('p', 'EUR', 'EUR', $1) RETURNING id",
        )
        .bind(user)
        .fetch_one(&pool)
        .await
        .unwrap();
        let asset: i64 = sqlx::query_scalar(
            "INSERT INTO assets (portfolio_id, symbol, name, asset_type, currency, isin)
             VALUES ($1, 'VWCE', 'Vanguard', 'ETF', 'EUR', 'IE00BK5BQT80') RETURNING id",
        )
        .bind(portfolio)
        .fetch_one(&pool)
        .await
        .unwrap();

        let mut conn = pool.acquire().await.unwrap();
        upsert_identity(
            &mut conn,
            asset,
            &Resolution {
                provider: "openfigi".into(),
                provider_symbol: "VWCE.DE".into(),
                source: "isin+venue",
            },
        )
        .await
        .expect("the first write inserts");
        // Backdated so that the refresh below is observable: `resolved_at` means "when this
        // symbol was last known to be right", and an update that left it alone would be a
        // re-resolution nobody could later tell from the original.
        sqlx::query("UPDATE asset_pricing_identity SET resolved_at = DATE '2020-01-01'")
            .execute(&mut *conn)
            .await
            .unwrap();

        upsert_identity(
            &mut conn,
            asset,
            &Resolution {
                provider: "openfigi".into(),
                provider_symbol: "VWCE.AS".into(),
                source: "isin-unique",
            },
        )
        .await
        .expect("the second write updates rather than failing");

        let rows: Vec<(i64, String, String, chrono::NaiveDate)> = sqlx::query_as(
            "SELECT asset_id, provider_symbol, source, resolved_at FROM asset_pricing_identity",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        // The date comes from the database rather than from `chrono::Utc::now()`:
        // `upsert_identity` writes `now()::date`, the *session's* date, and nothing pins the
        // server's timezone. Comparing it to the test process's UTC date passes all day and
        // fails for the hours the two disagree, on any non-UTC server.
        let today: chrono::NaiveDate = sqlx::query_scalar("SELECT now()::date")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        assert_eq!(
            rows,
            vec![(
                asset,
                "VWCE.AS".to_string(),
                "isin-unique".to_string(),
                today,
            )],
            "one row, replaced, with a refreshed resolved_at"
        );
    }
}
