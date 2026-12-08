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
use crate::services::assets::{Resolution, clear_prices, upsert_derived_identity};
use crate::services::identity::{IdentityResolver, ResolveOutcome, ResolveQuery, normalise_mic};

/// What one run found, per row of §7's taxonomy, plus the population this command cannot
/// reach at all.
///
/// `unknown` folds `UnknownSymbol` and `NoUniversalId` together: both mean "the provider has
/// nothing to map this to", the operator's action is the same (look at the symbol), and the
/// printed per-row label still tells the two apart. `no_isin` is counted separately because
/// it is not an outcome of a resolution — those assets are never asked about.
///
/// `changed` is the force mode's answer to the operator's question — "did this resolution
/// change?" — and is zero without `force`, where nothing that already had a row is asked
/// about. It counts resolved rows whose new symbol differs from the one stored before, a row
/// that had none included: an operator re-running `--apply --force` reads `changed 0` and knows
/// the run was a no-op.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RepairReport {
    pub resolved: usize,
    pub ambiguous: usize,
    pub unknown: usize,
    pub down: usize,
    pub rate_limited: usize,
    pub no_isin: usize,
    pub changed: usize,
}

/// How many rows one resolve request and one commit cover.
///
/// It does **not** decide how many jobs a single HTTP request carries:
/// [`crate::services::identity::OpenFigiResolver::resolve_many`] re-chunks to the adapter's own
/// limit (10 anonymous, 100 with a key), and the trait gives no way to ask it. What it bounds
/// is the write: a failure part-way through a run loses one chunk of identity rows, not the
/// whole run — and a rate-limited answer in one chunk cannot roll back a chunk that resolved.
const CHUNK: usize = 100;

/// A candidate: an asset with an ISIN that this run may resolve.
///
/// `previous_symbol` is the symbol of the identity row this run would replace, for the
/// resolver's own provider: `ON CONFLICT (asset_id, provider)` replaces exactly that row. It
/// is only read under `force`, where the operator's question is whether the resolution
/// changed; without force every candidate has no row at all.
#[derive(sqlx::FromRow)]
struct UnresolvedAsset {
    id: i64,
    symbol: String,
    isin: String,
    exchange: Option<String>,
    // Set for force's query and absent from the fill-missing one, which is what `default`
    // covers — the two candidate sets differ only by whether there was a row to compare to.
    #[sqlx(default)]
    previous_symbol: Option<String>,
}

/// Resolve every asset that has an ISIN and needs one, printing what it found.
///
/// `apply` is the difference between the dry run and the write. Ambiguous rows are never
/// written, either way: choosing one of several listings is a human decision, and a script
/// that guesses is the exact failure this design removes. `RateLimited`/`ProviderDown` skip
/// their rows for the same reason a resolution failure never fails a write (§7) — a repair run
/// is re-runnable, so the cost of a provider outage is "run it again", not "lost work".
///
/// Without `force`, an asset that already has a row is **not** re-resolved: the query filters
/// it out. A stored identity is a resolution somebody made, and filling the missing ones is
/// what a repair run means by default.
///
/// `force` is the other half of O9. "No TTL" means a resolution never expires, so a **wrong**
/// one would otherwise be permanent; force widens the candidates to any asset whose identity
/// is not a human's, and prints each row's previous symbol beside the new one, so the operator
/// can see what changed before running it with `--apply`. A `source='human'` row is never
/// touched, forced or not: a human's listing choice outranks the resolver permanently.
///
/// A database failure is the only error — "nothing resolved" is a report, not a failure — and
/// it is returned rather than counted, so the caller can exit non-zero and an operator does
/// not read an empty table as a clean run.
pub async fn reresolve_identity(
    pool: &DbPool,
    resolver: &dyn IdentityResolver,
    apply: bool,
    force: bool,
) -> anyhow::Result<RepairReport> {
    // Runtime SQL, matching `assets::upsert_identity`: the shapes here are this command's own
    // (a row it resolves, a count it reports) and not a model anything else reads.
    let candidates: Vec<UnresolvedAsset> = if force {
        // The fill-missing query, widened to rows the resolver wrote itself. Three clauses:
        // no human row for the asset (the permanent veto, O9); a row for *this* resolver's
        // provider, whose symbol is what the write replaces and therefore what the print
        // compares against; or no row at all, which stays in force's set because a forced run
        // is also a repair. A row from a *different* provider is left alone: it is not the one
        // `upsert_identity` would replace, and writing beside it would leave two resolutions
        // for one asset with nothing to choose between them.
        sqlx::query_as(
            "SELECT a.id, a.symbol, a.isin, a.exchange, i.provider_symbol AS previous_symbol
               FROM assets a
               LEFT JOIN asset_pricing_identity i
                      ON i.asset_id = a.id AND i.provider = $1
              WHERE a.isin IS NOT NULL
                AND trim(a.isin) <> ''
                AND NOT EXISTS (SELECT 1 FROM asset_pricing_identity h
                                 WHERE h.asset_id = a.id AND h.source = 'human')
                AND (i.asset_id IS NOT NULL
                     OR NOT EXISTS (SELECT 1 FROM asset_pricing_identity x
                                     WHERE x.asset_id = a.id))
              ORDER BY a.id",
        )
        .bind(resolver.provider())
        .fetch_all(pool)
        .await?
    } else {
        sqlx::query_as(
            "SELECT a.id, a.symbol, a.isin, a.exchange FROM assets a
              WHERE a.isin IS NOT NULL
                AND trim(a.isin) <> ''
                AND NOT EXISTS (SELECT 1 FROM asset_pricing_identity i WHERE i.asset_id = a.id)
              ORDER BY a.id",
        )
        .fetch_all(pool)
        .await?
    };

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
            print_row(asset, &outcome, force);
            match outcome {
                ResolveOutcome::Resolved {
                    provider_symbol, ..
                } => {
                    report.resolved += 1;
                    // A row that resolved to the symbol already stored is written anyway — the
                    // upsert refreshes `resolved_at`, which means "last known right" — but it
                    // is not a change, and an operator re-running force should not be told it
                    // was one.
                    if force && asset.previous_symbol.as_deref() != Some(provider_symbol.as_str())
                    {
                        report.changed += 1;
                    }
                    // What the read path was using before this run: the stored symbol, or
                    // the label when the asset had none. The identity is the key the price
                    // readers use, so a different value means the closes in `asset_prices`
                    // belong to the old spelling and must not be served as the new one.
                    let was = asset
                        .previous_symbol
                        .clone()
                        .unwrap_or_else(|| asset.symbol.clone());
                    resolved.push((
                        asset.id,
                        was != provider_symbol,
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
            for (asset_id, symbol_changed, identity) in &resolved {
                if *symbol_changed {
                    clear_prices(&mut tx, *asset_id).await.map_err(|e| {
                        anyhow::anyhow!("cached closes refused for asset {asset_id}: {e:?}")
                    })?;
                }
                // The guarded write, not the write paths': this command read its candidates
                // before it started asking the provider, and holds no lock in between. A
                // human's venue chosen during the run must not be overwritten.
                upsert_derived_identity(&mut tx, *asset_id, identity).await.map_err(|e| {
                    anyhow::anyhow!("identity row refused for asset {asset_id}: {e:?}")
                })?;
            }
            tx.commit().await?;
        }
    }

    report.print_summary(apply, force);
    Ok(report)
}

/// The provider-symbol cell in force mode: the new symbol with what it replaced.
///
/// `(unchanged)` rather than a bare symbol on purpose — an operator re-running force asks
/// "did this change?", and the bare answer looks the same either way. A row with nothing
/// before it was not replaced, so there is nothing to compare against and the bare symbol is
/// the honest output.
fn resolved_detail(provider_symbol: &str, previous: Option<&str>) -> String {
    match previous {
        Some(previous) if previous == provider_symbol => format!("{provider_symbol} (unchanged)"),
        Some(previous) => format!("{provider_symbol} (was {previous})"),
        None => provider_symbol.to_string(),
    }
}

/// One row of the table the command prints. This output *is* the dry run's product, so it is
/// the command's job rather than the caller's: the report is for tests and for the exit code.
///
/// Force's column is the previous symbol as well as the new one, because the operator's
/// question there is "did this change?" — a bare symbol reads identically whether it replaced
/// something or confirmed it.
fn print_row(asset: &UnresolvedAsset, outcome: &ResolveOutcome, force: bool) {
    let (label, provider_symbol) = match outcome {
        ResolveOutcome::Resolved {
            provider_symbol, ..
        } => (
            "resolved",
            if force {
                resolved_detail(provider_symbol, asset.previous_symbol.as_deref())
            } else {
                provider_symbol.clone()
            },
        ),
        ResolveOutcome::Ambiguous(_) => ("ambiguous", String::new()),
        ResolveOutcome::NoUniversalId => ("no-universal-id", String::new()),
        ResolveOutcome::UnknownSymbol => ("unknown", String::new()),
        ResolveOutcome::ProviderDown => ("provider-down", String::new()),
        ResolveOutcome::RateLimited { .. } => ("rate-limited", String::new()),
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
    fn print_summary(&self, apply: bool, force: bool) {
        println!();
        println!(
            "resolved {}  ambiguous {}  unknown {}  provider-down {}  rate-limited {}",
            self.resolved, self.ambiguous, self.unknown, self.down, self.rate_limited
        );
        println!(
            "no isin (not repairable by this command, priced by label): {}",
            self.no_isin
        );
        // Force's whole product is the difference, so the count of what differed is the line
        // an operator checks a second run against. The wording tracks `apply` because a dry
        // run's "changed" is a promise, not a record.
        if force {
            let verb = if apply { "changed" } else { "would change" };
            println!(
                "{verb} {} of {} re-resolved row(s)",
                self.changed, self.resolved
            );
        }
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

    /// The `ON CONFLICT … DO UPDATE` arm of the repair write, which the write paths cannot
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
        upsert_derived_identity(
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

        upsert_derived_identity(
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

    /// The human veto is enforced by the write, not only by the candidate read.
    ///
    /// The command reads its candidates once, then spends provider requests per chunk before
    /// writing. A user who chooses a venue inside that window is not in the read, and the
    /// unconditional `DO UPDATE` used to replace their row anyway. `upsert_derived_identity`
    /// refuses; the write paths (`upsert_identity`) still replace, because a PATCH that
    /// re-states a pair is the human speaking again.
    #[tokio::test]
    async fn a_derived_write_never_replaces_a_human_row() {
        use crate::services::assets::upsert_identity;

        let pool = test_db::test_pool(&test_db::next_caller("repair_human_guard")).await;
        let user: i64 = sqlx::query_scalar(
            "INSERT INTO users (issuer, subj, created_at)
             VALUES ('https://auth.test', 'repair-guard', now()) RETURNING id",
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
                provider_symbol: "VWCE.AS".into(),
                source: "human",
            },
        )
        .await
        .expect("the human's row lands");

        upsert_derived_identity(
            &mut conn,
            asset,
            &Resolution {
                provider: "openfigi".into(),
                provider_symbol: "VWCE.DE".into(),
                source: "isin+venue",
            },
        )
        .await
        .expect("the guarded write is not an error");

        let (symbol, source): (String, String) =
            sqlx::query_as("SELECT provider_symbol, source FROM asset_pricing_identity")
                .fetch_one(&mut *conn)
                .await
                .unwrap();
        assert_eq!(
            (symbol.as_str(), source.as_str()),
            ("VWCE.AS", "human"),
            "a derived answer must never overwrite a human's choice"
        );
    }

    /// [`resolved_detail`] is three strings and no other logic — and those strings are force
    /// mode's whole product, because the operator's question is "did this change?". A bare
    /// symbol would answer the same way for a replacement and a confirmation, which is why
    /// `(unchanged)` exists and why this pins all three arms rather than the interesting one.
    #[test]
    fn resolved_detail_names_what_the_reresolve_replaced() {
        assert_eq!(resolved_detail("VWCE.DE", Some("VWCE.AS")), "VWCE.DE (was VWCE.AS)");
        assert_eq!(resolved_detail("VWCE.DE", Some("VWCE.DE")), "VWCE.DE (unchanged)");
        assert_eq!(resolved_detail("VWCE.DE", None), "VWCE.DE");
    }
}
