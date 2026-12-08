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
use crate::rate_limit::RequestBudget;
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
    /// The shared provider budget is spent. Raised **after** validation and dedupe, so the
    /// charge names what the provider would actually have been asked for.
    Budget { wait: Duration, charge: u32 },
}

/// How many provider requests this batch will cost, so the caller can charge its budget
/// before spending it. `ceil(items / 10)`, and zero when the table answers everything.
pub fn provider_requests(items: usize) -> u32 {
    provider_requests_for(JOBS_PER_REQUEST, items)
}

/// The same arithmetic for the resolver's own batch size. With an OpenFIGI key the
/// adapter carries 100 jobs per request, so charging ten ISINs per request would
/// over-state the cost tenfold and refuse a preview the provider would have served.
pub fn provider_requests_for(jobs_per_request: usize, items: usize) -> u32 {
    items.div_ceil(jobs_per_request.max(1)) as u32
}

/// Resolve a batch with no budget, for callers that have none to spend (tests and the
/// staging path's own tests). Production callers use [`resolve_batch_budgeted`].
pub async fn resolve_batch(
    pool: &PgPool,
    resolver: &dyn IdentityResolver,
    items: &[ItemRequest],
) -> Result<BatchResult, BatchError> {
    resolve_batch_budgeted(pool, resolver, items, None).await
}

/// Resolve a batch, charging `budget` for what the provider will actually be asked.
///
/// The charge is taken **here**, after the venues are validated, the invalid ISINs are
/// answered without a provider, and the distinct pairs are collected — not by the caller
/// from the row count. A file of 100 transaction rows naming five instruments costs one
/// request, and a request the table can answer costs none; charging rows before any of
/// that refused a preview the provider never needed to serve, and charged a `400` for a
/// junk venue as if it had spent the user's minute.
pub async fn resolve_batch_budgeted(
    pool: &PgPool,
    resolver: &dyn IdentityResolver,
    items: &[ItemRequest],
    budget: Option<(&RequestBudget, i64)>,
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

    // Normalised once, because both the table read and the answer key use this spelling.
    let isins: Vec<String> = items
        .iter()
        .map(|it| it.isin.trim().to_ascii_uppercase())
        .collect();
    let mut wanted: Vec<String> = isins
        .iter()
        .filter(|isin| !isin.is_empty() && is_valid_isin(isin))
        .cloned()
        .collect();
    wanted.sort_unstable();
    wanted.dedup();

    // D6: the table first. Keyed by (isin, exchange) because at preview time the asset may
    // not exist, and ordered by a human's row first, then by recency, then by asset id so
    // two same-day rows cannot make the same preview answer differently between calls.
    let known = known_identities(pool, resolver.provider(), &wanted).await?;

    // The same rows indexed by ISIN alone, for a query that stated no venue. A staged
    // import never can (`ProposalAsset` carries no MIC), and a human's answer recorded at
    // XETR is the answer such a query wants — asking the provider again both costs a
    // request and returns `Ambiguous`, which writes the asset identity-less. Only an ISIN
    // known at several venues with *different* symbols stays a provider question, because
    // then the venue is what would decide it and the caller did not say.
    let mut by_isin: HashMap<&str, Option<(&String, &'static str)>> = HashMap::new();
    for ((isin, _mic), (provider_symbol, rule, ..)) in known.iter() {
        by_isin
            .entry(isin.as_str())
            .and_modify(|slot| {
                if let Some((existing, _)) = slot
                    && *existing != provider_symbol
                {
                    *slot = None;
                }
            })
            .or_insert(Some((provider_symbol, *rule)));
    }

    let mut results: Vec<Option<ItemResult>> = vec![None; items.len()];
    // Distinct (isin, mic) pairs still to ask about, each remembering where it appears, so
    // one ISIN twice costs one job and answers both rows.
    let mut ask: Vec<(String, Option<String>)> = Vec::new();
    let mut at: HashMap<(String, Option<String>), Vec<usize>> = HashMap::new();

    for (i, it) in items.iter().enumerate() {
        let isin = &isins[i];
        if isin.is_empty() || !is_valid_isin(isin) {
            results[i] = Some(ItemResult {
                client_ref: it.client_ref.clone(),
                outcome: ItemOutcome::NoUniversalId,
            });
            continue;
        }
        let key = (isin.clone(), mics[i].clone());
        let hit = known
            .get(&key)
            .map(|(provider_symbol, rule, ..)| (provider_symbol, *rule))
            .or_else(|| {
                // No venue stated: one known venue for this ISIN is not a guess.
                mics[i]
                    .is_none()
                    .then(|| by_isin.get(isin.as_str()).copied().flatten())
                    .flatten()
            });
        if let Some((provider_symbol, rule)) = hit {
            results[i] = Some(ItemResult {
                client_ref: it.client_ref.clone(),
                outcome: ItemOutcome::Resolved {
                    provider_symbol: provider_symbol.clone(),
                    // The table carries no ticker, name or type: those are provider
                    // fields, and a row answered here is answered without asking one.
                    ticker: None,
                    name: None,
                    security_type: None,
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
        // What the provider will actually be asked for, in requests. Charged before the
        // call and only when there is one.
        let cost = provider_requests_for(resolver.batch_size(), ask.len());
        if let Some((budget, user_id)) = budget
            && let Err(wait) = budget.try_spend(user_id, cost)
        {
            return Err(BatchError::Budget { wait, charge: cost });
        }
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

    // A row nobody answered is a provider that did not answer, and `provider_status` has
    // to say so: the shipped adapter returns one outcome per query, but a future one that
    // returns fewer would otherwise report `ok` over rows it left unverified.
    let mut unanswered = false;
    let items: Vec<ItemResult> = results
        .into_iter()
        .enumerate()
        .map(|(i, r)| match r {
            Some(result) => result,
            None => {
                unanswered = true;
                ItemResult {
                    client_ref: items[i].client_ref.clone(),
                    outcome: ItemOutcome::ProviderDown,
                }
            }
        })
        .collect();
    if unanswered {
        provider_status = ProviderStatus::Down;
    }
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

/// The table's answer for one pair, for the write paths (create and PATCH).
///
/// The same rule `resolve_batch` applies to a preview: the exact `(isin, mic)` pair first,
/// and — when the caller stated no venue — an ISIN the table knows at exactly one venue.
/// A write that re-asks a provider for an answer the table holds is how a re-import spends
/// the whole anonymous window twice.
///
/// `None` means "the table cannot answer"; the caller asks the provider. A failed read is
/// reported the same way on purpose: falling back to the provider is what every write did
/// before this table existed, so a hiccup costs a lookup, never a write.
pub async fn known_identity_for(
    pool: &PgPool,
    provider: &str,
    isin: &str,
    mic: Option<&str>,
) -> Option<(String, &'static str)> {
    let known = known_identities(pool, provider, &[isin.to_string()]).await.ok()?;
    if let Some((provider_symbol, rule, ..)) = known.get(&(isin.to_string(), mic.map(str::to_string))) {
        return Some((provider_symbol.clone(), rule));
    }
    if mic.is_some() {
        return None;
    }
    // No venue stated and the ISIN is known at exactly one venue: that answer is not a
    // guess. Several venues with different symbols stay a provider question.
    let mut found: Option<(&String, &'static str)> = None;
    for (symbol, rule, ..) in known.values() {
        match found {
            Some((seen, _)) if seen != symbol => return None,
            Some(_) => {}
            None => found = Some((symbol, rule)),
        }
    }
    found.map(|(symbol, rule)| (symbol.clone(), rule))
}

/// What the database already knows, keyed by the pair a preview asks about.
///
/// This reads across portfolios on purpose: `(isin, exchange)` names an instrument, not a
/// holding, so a second tenant importing the same fund gets the same answer the first one
/// paid for. What crosses the boundary is the instrument resolution itself — the provider
/// symbol and the rule that produced it. No label, name, portfolio or id does; a caller
/// can learn that *someone* has this pair recorded, which is a fact about the instrument.
///
/// Only the resolver's own provider is read: `(asset_id, provider)` is the key, and a row
/// written by a different adapter is not an answer this one can hand out. The predicate is
/// also bounded to the ISINs the batch asked about, so a preview is not an O(table) scan.
async fn known_identities(
    pool: &PgPool,
    provider: &str,
    isins: &[String],
) -> Result<HashMap<(String, Option<String>), (String, &'static str, Option<String>, Option<String>, Option<String>)>, BatchError> {
    let mut out = HashMap::new();
    if isins.is_empty() {
        return Ok(out);
    }
    let rows: Vec<(String, Option<String>, String, String)> = sqlx::query_as(
        "SELECT upper(a.isin), a.exchange, i.provider_symbol, i.source
           FROM asset_pricing_identity i
           JOIN assets a ON a.id = i.asset_id
          WHERE a.isin IS NOT NULL
            AND i.provider = $1
            AND upper(a.isin) = ANY($2)
          ORDER BY (i.source = 'human') DESC, i.resolved_at DESC, i.asset_id",
    )
    .bind(provider)
    .bind(isins)
    .fetch_all(pool)
    .await
    .map_err(|_| BatchError::Database)?;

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
