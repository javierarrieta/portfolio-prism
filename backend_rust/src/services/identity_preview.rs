//! Resolve a preview's rows, reading what is already known before asking anyone.
//!
//! One implementation, two callers: the `POST /api/assets/resolve-identity` route and
//! staging's pre-pass call this, so a previewed row and a staged row cannot mean different
//! things. Everything the caller needs to explain a row lives in `ItemOutcome`; the failure
//! of a third party is an outcome on the rows it touched, never an error for the batch.

use std::collections::HashMap;
use std::time::Duration;

use sqlx::PgPool;

use crate::api_routes::lookup::is_valid_isin;
use crate::services::identity::{
    normalise_mic, Candidate, IdentityResolver, ResolveOutcome, ResolveQuery,
};

/// One preview may not exceed this. A 100-item batch is ten anonymous OpenFIGI requests,
/// which is one user's whole minute; anything bigger belongs to `--reresolve-identity`.
pub const MAX_ITEMS: usize = 100;

/// Anonymous OpenFIGI carries 10 jobs per request. It is not read from the resolver because
/// the price is a property of the *account*, not of the adapter: a keyed deployment changes
/// the arithmetic (§11 R3), not this file's shape.
const JOBS_PER_REQUEST: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemRequest {
    pub client_ref: String,
    pub isin: String,
    pub exchange: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemOutcome {
    Resolved {
        provider_symbol: String,
        ticker: Option<String>,
        name: Option<String>,
        security_type: Option<String>,
        /// `source`'s vocabulary: `isin+venue`, `isin-unique`, or `human` when the table held
        /// a person's choice. The preview prints the rule that produced the answer (§4.1).
        rule: &'static str,
    },
    Ambiguous { candidates: Vec<Candidate> },
    NoUniversalId,
    UnknownSymbol,
    ProviderDown,
    RateLimited { retry_after: Option<Duration> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemResult {
    pub client_ref: String,
    pub outcome: ItemOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderStatus { Ok, RateLimited, Down }

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchResult {
    pub items: Vec<ItemResult>,
    pub resolved: usize,
    pub unverified: usize,
    pub provider_status: ProviderStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchError {
    TooManyItems { given: usize, max: usize },
    /// The venue is not a MIC. Named by `client_ref` so a CSV can point at the cell.
    InvalidExchange { client_ref: String },
    /// The identity table could not be read. A failed read is not "nothing known": the
    /// table is the required first consult, and degrading to an empty map would silently
    /// drop a `source='human'` row's precedence while reporting `provider_status: ok`.
    Database,
}

/// How many provider requests this batch will cost, so the caller can charge its budget
/// before spending it. `ceil(items / 10)`, and zero when the table answers everything.
pub fn provider_requests(items: usize) -> u32 {
    items.div_ceil(JOBS_PER_REQUEST) as u32
}

pub async fn resolve_batch(
    pool: &PgPool,
    resolver: &dyn IdentityResolver,
    items: &[ItemRequest],
) -> Result<BatchResult, BatchError> {
    if items.len() > MAX_ITEMS {
        return Err(BatchError::TooManyItems { given: items.len(), max: MAX_ITEMS });
    }

    // Validate every venue before any request: a 400 is cheaper than a chunk of provider
    // calls spent on a file whose exchange column is wrong in the same way throughout.
    let mut mics: Vec<Option<String>> = Vec::with_capacity(items.len());
    for it in items {
        let mic = normalise_mic(&it.exchange).map_err(|_| BatchError::InvalidExchange {
            client_ref: it.client_ref.clone(),
        })?;
        mics.push(mic);
    }

    // D6: the table first. Keyed by (isin, exchange) because at preview time the asset may
    // not exist, and ordered by resolved_at DESC so a human's row wins over a derived one
    // when both exist for the same pair.
    let known = known_identities(pool).await?;

    let mut results: Vec<Option<ItemResult>> = vec![None; items.len()];
    // Distinct (isin, mic) pairs still to ask about, each remembering where it appears, so
    // one ISIN twice costs one job and answers both rows.
    let mut ask: Vec<(String, Option<String>)> = Vec::new();
    let mut at: HashMap<(String, Option<String>), Vec<usize>> = HashMap::new();

    for (i, it) in items.iter().enumerate() {
        let isin = it.isin.trim().to_ascii_uppercase();
        if isin.is_empty() || !is_valid_isin(&isin) {
            results[i] = Some(ItemResult {
                client_ref: it.client_ref.clone(),
                outcome: ItemOutcome::NoUniversalId,
            });
            continue;
        }
        let key = (isin.clone(), mics[i].clone());
        if let Some((provider_symbol, rule, ticker, name, security_type)) = known.get(&key) {
            results[i] = Some(ItemResult {
                client_ref: it.client_ref.clone(),
                outcome: ItemOutcome::Resolved {
                    provider_symbol: provider_symbol.clone(),
                    ticker: ticker.clone(),
                    name: name.clone(),
                    security_type: security_type.clone(),
                    rule,
                },
            });
            continue;
        }
        at.entry(key.clone()).or_insert_with(|| { ask.push(key.clone()); Vec::new() })
            .push(i);
    }

    let mut provider_status = ProviderStatus::Ok;
    if !ask.is_empty() {
        let queries: Vec<ResolveQuery> = ask
            .iter()
            .map(|(isin, mic)| ResolveQuery { isin, mic: mic.as_deref() })
            .collect();
        let outcomes = resolver.resolve_many(&queries).await;
        for ((isin, mic), outcome) in ask.iter().zip(outcomes) {
            let Idx(rows) = Idx(at.remove(&(isin.clone(), mic.clone())).unwrap_or_default());
            let mapped = item_outcome(outcome, resolver.provider(), mic.is_some());
            match &mapped {
                ItemOutcome::RateLimited { .. } => provider_status = ProviderStatus::RateLimited,
                ItemOutcome::ProviderDown => provider_status = ProviderStatus::Down,
                _ => {}
            }
            for i in rows {
                results[i] = Some(ItemResult {
                    client_ref: items[i].client_ref.clone(),
                    outcome: mapped.clone(),
                });
            }
        }
    }

    let items: Vec<ItemResult> = results
        .into_iter()
        .enumerate()
        .map(|(i, r)| r.unwrap_or(ItemResult {
            client_ref: items[i].client_ref.clone(),
            outcome: ItemOutcome::ProviderDown,
        }))
        .collect();
    let resolved = items.iter().filter(|r| matches!(r.outcome, ItemOutcome::Resolved { .. })).count();
    let unverified = items.len() - resolved;
    Ok(BatchResult { items, resolved, unverified, provider_status })
}

struct Idx(Vec<usize>);

fn item_outcome(outcome: ResolveOutcome, provider: &'static str, had_venue: bool) -> ItemOutcome {
    let _ = provider; // one adapter today; the field exists so the table write can key it
    match outcome {
        ResolveOutcome::Resolved { provider_symbol, ticker, name, security_type } => {
            ItemOutcome::Resolved {
                provider_symbol,
                ticker,
                name,
                security_type,
                rule: if had_venue { "isin+venue" } else { "isin-unique" },
            }
        }
        ResolveOutcome::Ambiguous(candidates) => ItemOutcome::Ambiguous { candidates },
        ResolveOutcome::NoUniversalId => ItemOutcome::NoUniversalId,
        ResolveOutcome::UnknownSymbol => ItemOutcome::UnknownSymbol,
        ResolveOutcome::ProviderDown => ItemOutcome::ProviderDown,
        ResolveOutcome::RateLimited { retry_after } => ItemOutcome::RateLimited { retry_after },
    }
}

/// What the database already knows, keyed by the pair a preview asks about.
///
/// This reads across portfolios on purpose: `(isin, exchange)` names an instrument, not a
/// holding, so a second tenant importing the same fund gets the same answer the first one
/// paid for. Nothing caller-specific crosses the boundary — no symbol, no name, no portfolio.
async fn known_identities(
    pool: &PgPool,
) -> Result<HashMap<(String, Option<String>), (String, &'static str, Option<String>, Option<String>, Option<String>)>, BatchError> {
    let rows: Vec<(String, Option<String>, String, String)> = sqlx::query_as(
        "SELECT upper(a.isin), a.exchange, i.provider_symbol, i.source
           FROM asset_pricing_identity i
           JOIN assets a ON a.id = i.asset_id
          WHERE a.isin IS NOT NULL
          ORDER BY (i.source = 'human') DESC, i.resolved_at DESC",
    )
    .fetch_all(pool)
    .await
    .map_err(|_| BatchError::Database)?;

    let mut out = HashMap::new();
    for (isin, exchange, provider_symbol, source) in rows {
        let rule: &'static str = match source.as_str() {
            "human" => "human",
            "isin+venue" => "isin+venue",
            _ => "isin-unique",
        };
        out.entry((isin, exchange)).or_insert((provider_symbol, rule, None, None, None));
    }
    Ok(out)
}
