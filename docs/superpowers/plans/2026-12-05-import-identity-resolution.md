# Import Identity Resolution Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** One resolution endpoint that both import surfaces call, so a human sees what each row resolved to before it is written — with the rate budget, the per-item outage shape and the venue edit that O10 left open.

**Architecture:** A pure batching service (`services::identity_preview`) reads `asset_pricing_identity` first and asks the resolver only for what the table does not know; a thin route exposes it under a token bucket; the create path and the staging pre-pass call the same service, so a preview and a write cannot disagree about what a row means. Nothing about the resolver's own batching changes — this slice adds callers to a seam that already exists.

**Tech Stack:** Rust (Rocket 0.5, SQLx 0.8, Postgres 18), `async_trait`, `serde`/`utoipa` for the DTOs, React + TypeScript for the picker, bash for the gates.

**Spec:** `docs/superpowers/specs/2026-12-05-import-identity-resolution-design.md`. Read §4 (endpoint), §5 (write boundary), §6 (staging and the cap) before Task 1; §9 lists the tests each decision owes.

## Global Constraints

- **No migration.** The spec's §8 says a migration means the design is wrong: the endpoint reads existing columns, staging writes existing JSONB, the venue edit extends a payload. If a task finds itself needing one, stop and report rather than adding it.
- **Anonymous OpenFIGI only**: 25 requests/min, 10 jobs per request, shared process-wide with staging, `GET /api/assets/lookup` and the repair command. The keyed path (`batch_size() == 100`) stays unexercised.
- **No endpoint accepts a provider symbol from a client.** `assets.exchange` plus `isin` is what a request may carry; the provider spelling is derived server-side, always.
- **Outage is per item.** A 200 with per-row outcomes, never a 5xx because a third party is having a bad minute.
- **`symbol` remains non-editable.** `AssetUpdate` gains `isin` and `exchange` and nothing else.
- **Cap 100 items per request**, 10 requests/min burst 10 per user, 20 requests/min process-wide, over budget `429` + `Retry-After`.
- **Twelve backend gates** at every commit, in `AGENTS.md`'s order.

## Review Focus

Five inputs the spec implies but no single task naturally exercises, most likely to bite first:

1. **A CSV row with no ISIN.** Ordinary, and the common case for statements that never printed one. It must preview as `no_universal_id` and let the import continue — a batch rejected because one row lacked an identifier would make the endpoint useless on the real files. → Task 1, Task 3.
2. **A provider that dies or is rate-limited mid-batch.** The rows that resolved must come back resolved, the response must be a 200, and the caller must be able to tell which rows are unverified. → Task 1, Task 3.
3. **A junk venue in the exchange column** (`"xetra"`, `"XETRA "`, `"12"`). It must be a `400` naming the field, not a 500 from the column's `CHECK`. → Task 3.
4. **Re-importing a database that already resolved.** Must cost zero provider calls, or the 250/min window is spent confirming what is already known. → Task 1, Task 2.
5. **The same ISIN appearing twice in one file.** Both rows must resolve, neither may be deduplicated away, and the bucket must count *requests* (`ceil(items/10)`), not items. → Task 1, Task 2.

---

## File Structure

| File | Responsibility | Task |
| --- | --- | --- |
| `src/rate_limit.rs` | the token bucket: per-user and process-wide, nothing HTTP-specific | 1 |
| `src/services/identity_preview.rs` | table-before-provider, chunking, per-item outcomes, the cap | 2 |
| `src/api_routes/resolve_identity.rs` | the DTOs, the route, the 400/422 mapping | 3 |
| `src/api_routes/transactions.rs` | `source='human'` on create, the probe, `AssetUpdate` | 4, 5 |
| `src/services/identity.rs` | `priceability` probe (one Yahoo call through `classify_chart_failure`) | 4 |
| `src/agent/staging.rs` | the stage-time pre-pass and `approve`'s re-resolve | 6 |
| `frontend/src/components/ListingPicker.tsx` | renders `candidates`, returns a venue | 7 |
| `frontend/src/components/CsvImportModal.tsx` | calls the endpoint, renders the preview | 7 |
| `src/openapi.rs`, `tests/route_coverage_test.rs` | the route's two inventories | 3 |

---

### Task 1: The token bucket

**Files:**
- Create: `backend_rust/src/rate_limit.rs`
- Modify: `backend_rust/src/lib.rs` (one `pub mod rate_limit;`)
- Test: same file's `mod tests` (the bucket is pure arithmetic; no database)

**Interfaces:**
- Produces: `pub struct TokenBucket` with `pub fn new(per_minute: u32, burst: u32) -> Self` and `pub fn try_acquire(&mut self, cost: u32, now: Instant) -> Result<(), Duration>`; `pub struct RequestBudget` with `pub fn try_spend(&self, user_id: i64, cost: u32) -> Result<(), Duration>`.
- Note: `now` is a parameter, not `Instant::now()` inside, so the tests do not sleep.

- [ ] **Step 1: Write the failing tests**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_bucket_allows_a_burst_then_refills_at_the_stated_rate() {
        let t0 = Instant::now();
        let mut b = TokenBucket::new(10, 10);
        for _ in 0..10 {
            assert!(b.try_acquire(1, t0).is_ok(), "the burst is ten");
        }
        let refused = b.try_acquire(1, t0).expect_err("the eleventh is refused");
        assert!(refused <= Duration::from_secs(60), "and says when to come back");
        // Ten per minute is one every six seconds.
        assert!(b.try_acquire(1, t0 + Duration::from_secs(6)).is_ok());
    }

    #[test]
    fn a_cost_larger_than_the_burst_is_refused_rather_than_waited_for() {
        let t0 = Instant::now();
        let mut b = TokenBucket::new(10, 10);
        // A 100-item preview is ten provider requests. Three at a time is what the route asks
        // for, so the cost must be honoured as a cost, not as a loop of single acquires.
        assert!(b.try_acquire(10, t0).is_ok());
        assert!(b.try_acquire(1, t0).is_err());
        assert!(
            TokenBucket::new(10, 2).try_acquire(3, t0).is_err(),
            "a cost the bucket can never hold is a refusal, not a hang"
        );
    }

    #[test]
    fn the_budget_is_per_user_and_per_process() {
        let t0 = Instant::now();
        let budget = RequestBudget::new(10, 10, 3);
        assert!(budget.try_spend(1, 1).is_ok());
        assert!(budget.try_spend(2, 1).is_ok(), "another user has their own");
        assert!(budget.try_spend(3, 1).is_ok());
        let refused = budget.try_spend(4, 1).expect_err("the process ceiling is three");
        assert!(refused > Duration::ZERO);
    }
}
```

- [ ] **Step 2: Run to watch them fail**

Run: `cd backend_rust && cargo test --lib rate_limit`
Expected: FAIL — `no module named rate_limit`, or `cannot find struct TokenBucket`.

- [ ] **Step 3: Implement**

```rust
//! The rate budget, as arithmetic rather than as middleware.
//!
//! Anonymous OpenFIGI is 25 requests/minute at 10 jobs, shared by every caller in this
//! process: the resolve endpoint, staging's pre-pass, `GET /api/assets/lookup` and the
//! repair command. Nothing in `src/` limited anything before this — the OIDC spec promised a
//! per-user bucket on `lookup` and it was never built — so this is the first, and it is
//! written as a seam rather than inline in a handler so the second caller can use it.
//!
//! In-process and per-replica. One replica makes the numbers true; two double them. That is
//! recorded in the spec's §10, not hidden here.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A token bucket. `per_minute` refills continuously; `burst` is the ceiling it may hold.
pub struct TokenBucket {
    per_minute: f64,
    burst: f64,
    tokens: f64,
    last: Instant,
}

impl TokenBucket {
    pub fn new(per_minute: u32, burst: u32) -> Self {
        Self {
            per_minute: per_minute as f64,
            burst: burst as f64,
            tokens: burst as f64,
            last: Instant::now(),
        }
    }

    /// Spend `cost` tokens, or answer how long to wait.
    ///
    /// A cost larger than the burst is refused outright rather than partially spent: the
    /// caller asked for something this bucket can never grant, and a refusal that says so is
    /// better than one that drains the bucket and still fails.
    pub fn try_acquire(&mut self, cost: u32, now: Instant) -> Result<(), Duration> {
        let cost = cost as f64;
        if cost > self.burst {
            return Err(Duration::from_secs(
                ((60.0 * cost) / self.per_minute.max(1.0)).ceil() as u64,
            ));
        }
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.tokens = (self.tokens + (elapsed * self.per_minute / 60.0)).min(self.burst);
        self.last = now;
        if self.tokens >= cost {
            self.tokens -= cost;
            Ok(())
        } else {
            let missing = cost - self.tokens;
            Err(Duration::from_secs_f64((60.0 * missing) / self.per_minute.max(1.0)))
        }
    }
}

/// Per-user buckets in front of a process-wide one. Both must grant.
pub struct RequestBudget {
    per_user: Mutex<HashMap<i64, TokenBucket>>,
    per_user_rate: u32,
    per_user_burst: u32,
    process: Mutex<TokenBucket>,
}

impl RequestBudget {
    /// `process_per_minute` is the ceiling the *endpoint* may spend, not the provider's: the
    /// spec leaves ~5 requests/min of the 25 for staging and `lookup` (D4).
    pub fn new(per_user_rate: u32, per_user_burst: u32, process_per_minute: u32) -> Self {
        Self {
            per_user: Mutex::new(HashMap::new()),
            per_user_rate,
            per_user_burst,
            process: Mutex::new(TokenBucket::new(process_per_minute, process_per_minute)),
        }
    }

    pub fn try_spend(&self, user_id: i64, cost: u32) -> Result<(), Duration> {
        let now = Instant::now();
        let mut users = self.per_user.lock().expect("the budget lock is not poisoned");
        let entry = users
            .entry(user_id)
            .or_insert_with(|| TokenBucket::new(self.per_user_rate, self.per_user_burst));
        entry.try_acquire(cost, now)?;
        let mut process = self.process.lock().expect("the budget lock is not poisoned");
        process.try_acquire(cost, now)
    }
}
```

Add to `src/lib.rs` beside the other `pub mod` lines: `pub mod rate_limit;`

- [ ] **Step 4: Run to watch them pass**

Run: `cd backend_rust && cargo test --lib rate_limit`
Expected: 3 passed.

- [ ] **Step 5: Commit**

```bash
git add src/rate_limit.rs src/lib.rs
git commit -m "feat(rate): a token bucket, because the provider window is shared

Anonymous OpenFIGI is 25 requests/minute for the whole process - the endpoint, staging's
pre-pass, lookup and the repair command all draw on it. Nothing in src/ limited anything
before this: the OIDC spec promised a per-user bucket on lookup and it was never built.

The clock is a parameter, so the tests exercise refill without sleeping. A cost the bucket
can never hold is refused with a wait rather than partially spent."
```

---

### Task 2: The batching service

**Files:**
- Create: `backend_rust/src/services/identity_preview.rs`
- Modify: `backend_rust/src/services/mod.rs` (one `pub mod identity_preview;`)
- Test: same file's `mod tests`, plus `backend_rust/tests/resolve_identity_test.rs` for the database half

**Interfaces:**
- Consumes: `IdentityResolver::resolve_many(&[ResolveQuery { isin, mic }]) -> Vec<ResolveOutcome>`, `normalise_mic(&str) -> Result<Option<String>, MicError>`, `is_valid_isin(&str) -> bool`.
- Produces:
  - `pub const MAX_ITEMS: usize = 100;`
  - `pub struct ItemRequest { pub client_ref: String, pub isin: String, pub exchange: String }`
  - `pub enum ItemOutcome { Resolved { provider_symbol: String, ticker: Option<String>, name: Option<String>, security_type: Option<String>, rule: &'static str }, Ambiguous { candidates: Vec<Candidate> }, NoUniversalId, UnknownSymbol, ProviderDown, RateLimited { retry_after: Option<Duration> } }`
  - `pub struct ItemResult { pub client_ref: String, pub outcome: ItemOutcome }`
  - `pub enum BatchError { TooManyItems { given: usize, max: usize }, InvalidExchange { client_ref: String } }`
  - `pub struct BatchResult { pub items: Vec<ItemResult>, pub resolved: usize, pub unverified: usize, pub provider_status: ProviderStatus }`
  - `pub enum ProviderStatus { Ok, RateLimited, Down }`
  - `pub async fn resolve_batch(pool: &PgPool, resolver: &dyn IdentityResolver, items: &[ItemRequest]) -> Result<BatchResult, BatchError>`

- [ ] **Step 1: Write the failing tests — the database half, in `tests/resolve_identity_test.rs`**

```rust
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
        &pool, pid, "VWCE", "Vanguard", Some("IE00BK5BZW86"), Some("XETR")
    ).await;
    common::seed_identity(&pool, aid, "openfigi", "VWCE.DE", "human").await;

    let resolver = FakeResolver::always(ResolveOutcome::ProviderDown);
    let out = resolve_batch(&pool, &resolver, &[item("row-1", "IE00BK5BZW86", "XETR")])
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
        (vec!["IE00BK5BZW86"], ResolveOutcome::Resolved {
            provider_symbol: "VWCE.DE".into(), ticker: Some("VWCE".into()),
            name: Some("Vanguard FTSE All-World".into()), security_type: Some("ETF".into()),
        }),
        (vec!["GB00B3X7QG63"], ResolveOutcome::RateLimited { retry_after: None }),
    ]);
    let out = resolve_batch(&pool, &resolver, &[
        item("a", "IE00BK5BZW86", "XETR"),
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
```

The fixtures this needs are **new**, and their signature style is fixed by the two that already
exist: `seed_portfolio(pool, owner_id, name, currency)` (`tests/common/mod.rs:449`) and
`seed_asset(pool, portfolio_id, symbol, name)` (`:465`) — neither carries `isin`/`exchange`,
because both predate 1a. Add these beside them:

```rust
/// An asset carrying the identity columns 1a added, for tests that resolve rather than price.
#[allow(dead_code)]
pub async fn seed_asset_identity(
    pool: &DbPool,
    portfolio_id: i64,
    symbol: &str,
    name: &str,
    isin: Option<&str>,
    exchange: Option<&str>,
) -> i64 {
    let res = sqlx::query_as::<_, (i64,)>(
        "INSERT INTO assets (portfolio_id, symbol, name, asset_type, currency, isin, exchange)
         VALUES ($1, $2, $3, 'STOCK', 'USD', $4, $5) RETURNING id",
    )
    .bind(portfolio_id).bind(symbol).bind(name).bind(isin).bind(exchange)
    .fetch_one(pool).await.unwrap();
    res.0
}

/// One identity row. `source` is the column's own vocabulary (`isin+venue`, `isin-unique`,
/// `human`) — the CHECK in 0007 refuses anything else, which is the point of passing it here.
#[allow(dead_code)]
pub async fn seed_identity(
    pool: &DbPool, asset_id: i64, provider: &str, provider_symbol: &str, source: &str,
) {
    sqlx::query(
        "INSERT INTO asset_pricing_identity (asset_id, provider, provider_symbol, source)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (asset_id, provider) DO UPDATE
           SET provider_symbol = EXCLUDED.provider_symbol, source = EXCLUDED.source",
    )
    .bind(asset_id).bind(provider).bind(provider_symbol).bind(source)
    .execute(pool).await.unwrap();
}
```

`FakeResolver` needs a call counter for these tests: add `calls: std::sync::atomic::AtomicUsize` to it, increment once per `resolve_many`, expose `pub fn calls(&self) -> usize`. `#[cfg(debug_assertions)]` keeps it out of release builds.

- [ ] **Step 2: Run to watch them fail**

Run: `cd backend_rust && export DATABASE_URL=$(bash scripts/dev-db.sh | tail -1) && cargo test --test resolve_identity_test`
Expected: FAIL — `no module named identity_preview`.

- [ ] **Step 3: Implement**

```rust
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
}

/// How many provider requests this batch will cost, so the caller can charge its budget
/// before spending it. `ceil(items / 10)`, and zero when the table answers everything.
pub fn provider_requests(items: usize) -> u32 {
    ((items + JOBS_PER_REQUEST - 1) / JOBS_PER_REQUEST) as u32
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
    let known = known_identities(pool).await;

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
) -> HashMap<(String, Option<String>), (String, &'static str, Option<String>, Option<String>, Option<String>)> {
    let rows: Vec<(String, Option<String>, String, String)> = sqlx::query_as(
        "SELECT upper(a.isin), a.exchange, i.provider_symbol, i.source
           FROM asset_pricing_identity i
           JOIN assets a ON a.id = i.asset_id
          WHERE a.isin IS NOT NULL
          ORDER BY (i.source = 'human') DESC, i.resolved_at DESC",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut out = HashMap::new();
    for (isin, exchange, provider_symbol, source) in rows {
        let rule: &'static str = match source.as_str() {
            "human" => "human",
            "isin+venue" => "isin+venue",
            _ => "isin-unique",
        };
        out.entry((isin, exchange)).or_insert((provider_symbol, rule, None, None, None));
    }
    out
}
```

Register the module in `src/services/mod.rs` (`pub mod identity_preview;`).

If `ResolveOutcome`'s `Resolved` field names differ from the four above, copy them from `src/services/identity.rs:148-175` rather than guessing — the compiler will say.

- [ ] **Step 4: Run to watch them pass**

Run: `cd backend_rust && cargo test --test resolve_identity_test`
Expected: 6 passed.

- [ ] **Step 5: Commit**

```bash
git add src/services/identity_preview.rs src/services/mod.rs tests/resolve_identity_test.rs tests/common/mod.rs src/services/identity.rs
git commit -m "feat(identity): one batching service, table before provider

A preview's rows resolve in one place, so the route and staging's pre-pass cannot disagree
about what a row means. The table answers first - O9 already decided a resolution never
expires, and a re-import of a resolved database should cost nothing, not thirty requests.

Per-item outcomes, because the resolver trait already promises a rate-limited job does not
discard the items that resolved. A junk MIC is named by the caller's own row label, and one
ISIN twice is one question with two answers."
```

---

### Task 3: The route and its two inventories

**Files:**
- Create: `backend_rust/src/api_routes/resolve_identity.rs`
- Modify: `backend_rust/src/api_routes/mod.rs`, `backend_rust/src/lib.rs` (mount + `manage` the budget), `backend_rust/src/openapi.rs`
- Modify: `backend_rust/tests/route_coverage_test.rs`
- Test: `backend_rust/tests/resolve_identity_route_test.rs`

**Interfaces:**
- Consumes: `resolve_batch`, `provider_requests`, `RequestBudget` (Tasks 1–2).
- Produces: `POST /api/assets/resolve-identity`; DTOs `ResolveRequest { items: Vec<ItemRequestDto> }`, `ResolveResponse { items: Vec<ItemResultDto>, provider_status: String, resolved: usize, unverified: usize }`.

- [ ] **Step 1: Write the failing route tests**

```rust
mod common;
use backend_rust::services::identity::{FakeResolver, ResolveOutcome};
use common::{build_rocket_with_identity, db_with_user};

fn body(items: serde_json::Value) -> serde_json::Value {
    serde_json::json!({ "items": items })
}

#[rocket::async_test]
async fn the_cap_answers_422_and_a_junk_mic_answers_400() {
    let (pool, uid) = db_with_user("route-cap").await;
    let client = rocket::local::asynchronous::Client::tracked(
        build_rocket_with_identity(pool, uid, FakeResolver::always(ResolveOutcome::NoUniversalId)),
    ).await.unwrap();

    let too_many: Vec<serde_json::Value> = (0..101)
        .map(|i| serde_json::json!({"client_ref": format!("r{i}"), "isin": "", "exchange": ""}))
        .collect();
    let resp = client.post("/api/assets/resolve-identity")
        .header(common::session_header())
        .json(&body(serde_json::Value::Array(too_many)))
        .dispatch().await;
    assert_eq!(resp.status(), rocket::http::Status::UnprocessableEntity);
    let json: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(json["max"], 100, "the refusal names the cap");

    let resp = client.post("/api/assets/resolve-identity")
        .header(common::session_header())
        .json(&body(serde_json::json!([{"client_ref":"row-3","isin":"US0378331005","exchange":"12"}])))
        .dispatch().await;
    assert_eq!(resp.status(), rocket::http::Status::BadRequest);
    let json: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(json["client_ref"], "row-3", "the refusal names the row");
}

#[rocket::async_test]
async fn a_provider_outage_is_a_200_with_unverified_rows() {
    // Review Focus 2 over HTTP: D5 has to survive the status code, not only the service.
    let (pool, uid) = db_with_user("route-outage").await;
    let client = rocket::local::asynchronous::Client::tracked(
        build_rocket_with_identity(pool, uid, FakeResolver::always(ResolveOutcome::ProviderDown)),
    ).await.unwrap();

    let resp = client.post("/api/assets/resolve-identity")
        .header(common::session_header())
        .json(&body(serde_json::json!([{"client_ref":"a","isin":"IE00BK5BZW86","exchange":"XETR"}])))
        .dispatch().await;
    assert_eq!(resp.status(), rocket::http::Status::Ok);
    let json: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(json["provider_status"], "down");
    assert_eq!(json["unverified"], 1);
    assert_eq!(json["items"][0]["client_ref"], "a");
}

#[rocket::async_test]
async fn a_second_call_in_the_same_minute_is_rate_limited_with_a_retry_after() {
    // D4: the bucket is per user, and the response says when, because a UI that spins is a
    // UI that believes the provider is at fault.
    let (pool, uid) = db_with_user("route-bucket").await;
    let client = rocket::local::asynchronous::Client::tracked(
        build_rocket_with_identity(pool, uid, FakeResolver::always(ResolveOutcome::NoUniversalId)),
    ).await.unwrap();
    // Ten full-size requests spend the burst; the eleventh is refused.
    for _ in 0..10 {
        let items: Vec<serde_json::Value> = (0..100)
            .map(|i| serde_json::json!({"client_ref": format!("r{i}"), "isin": "", "exchange": ""}))
            .collect();
        let resp = client.post("/api/assets/resolve-identity")
            .header(common::session_header())
            .json(&body(serde_json::Value::Array(items)))
            .dispatch().await;
        assert_eq!(resp.status(), rocket::http::Status::Ok);
    }
    let resp = client.post("/api/assets/resolve-identity")
        .header(common::session_header())
        .json(&body(serde_json::json!([{"client_ref":"x","isin":"","exchange":""}])))
        .dispatch().await;
    assert_eq!(resp.status(), rocket::http::Status::TooManyRequests);
    assert!(resp.headers().get_one("Retry-After").is_some());
}
```

Note on the bucket test: the cost is charged for **requests the batch would make**, so a batch of 100 rows with no ISINs costs **zero** and never spends the bucket. That is deliberate — a file of unresolvable rows must not be rate-limited — and it is why the test above uses real ISINs when it needs to spend:

```rust
let items: Vec<serde_json::Value> = (0..100)
    .map(|i| serde_json::json!({"client_ref": format!("r{i}"), "isin": "US0378331005", "exchange": ""}))
    .collect();
```

Use that version in the loop; document the distinction in the handler with the comment shown in Step 3.

- [ ] **Step 2: Run to watch them fail**

Run: `cd backend_rust && cargo test --test resolve_identity_route_test`
Expected: FAIL — 404 on the path, because nothing is mounted.

- [ ] **Step 3: Implement the route**

```rust
//! `POST /api/assets/resolve-identity`: what an import preview shows before it writes.
//!
//! The batch's rows are answered per item, in the order they were sent, each echoing the
//! caller's own `client_ref`. A provider failure is an outcome on the rows it touched, never
//! a status for the batch: §7 of the identity spec says an import proceeds when the provider
//! is down, and a preview that refused to render would be a worse answer than one that says
//! "unverified".

use std::sync::Arc;
use std::time::Duration;

use rocket::http::{Header, Status};
use rocket::serde::json::Json;
use rocket::State;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::auth::guard::AuthedUser;
use crate::rate_limit::RequestBudget;
use crate::services::identity::{Candidate, IdentityResolver};
use crate::services::identity_preview::{
    provider_requests, resolve_batch, BatchError, ItemOutcome, ItemRequest, ProviderStatus,
};

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ItemRequestDto {
    /// The caller's own row label, echoed back verbatim. Opaque to the server.
    pub client_ref: String,
    #[serde(default)]
    pub isin: String,
    /// ISO 10383 MIC. Empty means the statement did not say.
    #[serde(default)]
    pub exchange: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ResolveRequest {
    pub items: Vec<ItemRequestDto>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ResolveResponse {
    pub items: Vec<ItemResultDto>,
    pub provider_status: String,
    pub resolved: usize,
    pub unverified: usize,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ItemResultDto {
    pub client_ref: String,
    pub kind: String,
    pub provider_symbol: Option<String>,
    pub ticker: Option<String>,
    pub name: Option<String>,
    pub security_type: Option<String>,
    pub rule: Option<String>,
    pub candidates: Vec<CandidateDto>,
    pub retry_after_seconds: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct CandidateDto {
    pub provider_symbol: String,
    pub exch_code: String,
    pub name: String,
}

fn dto(client_ref: &str, outcome: ItemOutcome) -> ItemResultDto {
    let (kind, provider_symbol, ticker, name, security_type, rule, candidates, retry) =
        match outcome {
            ItemOutcome::Resolved { provider_symbol, ticker, name, security_type, rule } =>
                ("resolved", Some(provider_symbol), ticker, name, security_type, Some(rule.to_string()), Vec::new(), None),
            ItemOutcome::Ambiguous { candidates } => ("ambiguous", None, None, None, None, None,
                candidates.into_iter().map(|Candidate { provider_symbol, exch_code, name }| CandidateDto { provider_symbol, exch_code, name }).collect(), None),
            ItemOutcome::NoUniversalId => ("no_universal_id", None, None, None, None, None, Vec::new(), None),
            ItemOutcome::UnknownSymbol => ("unknown_symbol", None, None, None, None, None, Vec::new(), None),
            ItemOutcome::ProviderDown => ("provider_down", None, None, None, None, None, Vec::new(), None),
            ItemOutcome::RateLimited { retry_after } =>
                ("rate_limited", None, None, None, None, None, Vec::new(), retry_after.map(|d: Duration| d.as_secs())),
        };
    ItemResultDto { client_ref: client_ref.to_string(), kind: kind.to_string(), provider_symbol, ticker, name, security_type, rule, candidates, retry_after_seconds: retry }
}

#[utoipa::path(
    post,
    path = "/api/assets/resolve-identity",
    request_body = ResolveRequest,
    responses(
        (status = 200, description = "One outcome per row, in the order sent. A provider failure is per item: `provider_status` says whether any row is unverified and why", body = ResolveResponse),
        (status = 400, description = "A row's `exchange` is not a MIC; the body names the row"),
        (status = 422, description = "More than 100 items; the body names the cap"),
        (status = 429, description = "The caller's preview budget is spent; `Retry-After` says for how long")
    )
)]
#[post("/assets/resolve-identity", data = "<req>")]
pub async fn resolve_identity(
    user: AuthedUser,
    req: Json<ResolveRequest>,
    pool: &State<crate::db::DbPool>,
    resolver: &State<Arc<dyn IdentityResolver>>,
    budget: &State<Arc<RequestBudget>>,
) -> Result<Json<ResolveResponse>, (Status, Header<'static>, Json<serde_json::Value>)> {
    let items: Vec<ItemRequest> = req
        .items
        .iter()
        .map(|i| ItemRequest {
            client_ref: i.client_ref.clone(),
            isin: i.isin.clone(),
            exchange: i.exchange.clone(),
        })
        .collect();

    // Charged before the work, and only for rows that will actually reach a provider: a file
    // of rows with no ISIN costs nothing and must not spend a budget another caller needs.
    // `provider_requests` is the upper bound - the table may answer some of them first.
    let charge = provider_requests(items.iter().filter(|i| !i.isin.trim().is_empty()).count());
    if charge > 0 {
        if let Err(wait) = budget.inner().try_spend(user.id, charge) {
            let secs = wait.as_secs().max(1);
            return Err((
                Status::TooManyRequests,
                Header::new("Retry-After", secs.to_string()),
                Json(serde_json::json!({
                    "error": "rate_limited",
                    "detail": format!("this preview costs {charge} provider requests; retry in {secs}s")
                })),
            ));
        }
    }

    match resolve_batch(pool.inner(), resolver.inner().as_ref(), &items).await {
        Ok(batch) => Ok(Json(ResolveResponse {
            items: batch.items.iter().map(|r| dto(&r.client_ref, r.outcome.clone())).collect(),
            provider_status: match batch.provider_status {
                ProviderStatus::Ok => "ok".into(),
                ProviderStatus::RateLimited => "rate_limited".into(),
                ProviderStatus::Down => "down".into(),
            },
            resolved: batch.resolved,
            unverified: batch.unverified,
        })),
        Err(BatchError::TooManyItems { given, max }) => Err((
            Status::UnprocessableEntity,
            Header::new("Content-Type", "application/json"),
            Json(serde_json::json!({"error": "too_many_items", "given": given, "max": max})),
        )),
        Err(BatchError::InvalidExchange { client_ref }) => Err((
            Status::BadRequest,
            Header::new("Content-Type", "application/json"),
            Json(serde_json::json!({
                "error": "invalid_exchange",
                "client_ref": client_ref,
                "detail": "exchange must be an ISO 10383 MIC, or empty"
            })),
        )),
    }
}
```

Then: `pub mod resolve_identity;` in `src/api_routes/mod.rs`; mount it in `src/lib.rs`'s `/api` `routes![]` block next to `lookup_isin`; `.manage(std::sync::Arc::new(RequestBudget::new(10, 10, 20)))` beside the other `manage` calls; register the handler and the two DTOs in `src/openapi.rs`'s `paths`/`components` lists.

- [ ] **Step 4: Update the route inventory**

In `tests/route_coverage_test.rs`'s `PROTECTED_ROUTES`, add:

```rust
    // Authenticated, and it resolves nothing the caller supplies: the batch names ISIN+MIC
    // pairs, and everything it answers is either public market data or a resolution already
    // paid for. It touches no portfolio, asset or transaction row, so there is no id for the
    // chokepoint to grade - the same reason `GET /api/assets/lookup` is `None` above.
    ("POST", "/api/assets/resolve-identity", None),
```

and extend that test's doc comment, which counts the routes with `None`, from six to seven.

- [ ] **Step 5: Regenerate the OpenAPI document and run the three gates that see a new route**

Run:
```bash
cd backend_rust
cargo run --bin backend_rust -- --print-openapi > ../docs/openapi/openapi.json
cargo test --test route_coverage_test --test openapi_test --test resolve_identity_route_test
bash scripts/check_access_gate.sh
```
Expected: all pass, and `check_access_gate.sh` prints the route as satisfied by Rule A/C (it takes `AuthedUser`; it resolves no `WHERE id`, so Rule B does not apply).

- [ ] **Step 6: Commit**

```bash
git add src/api_routes/resolve_identity.rs src/api_routes/mod.rs src/lib.rs src/openapi.rs \
        tests/route_coverage_test.rs tests/resolve_identity_route_test.rs ../docs/openapi/openapi.json
git commit -m "feat(identity): POST /api/assets/resolve-identity, with a budget in front of it

One route, the shape the preview needs: per-item outcomes in the order sent, the caller's
own row label echoed back, and a top-level status that says whether any row is unverified.
A provider outage is a 200; the cap is a 422 naming the cap; a junk MIC is a 400 naming the
row, not a 500 from the column's CHECK.

The budget is charged for provider requests, so a file of rows with no ISIN costs nothing."
```

---

### Task 4: The write boundary — `source='human'` and the probe

**Files:**
- Modify: `backend_rust/src/api_routes/transactions.rs` (`create_asset`, `resolve_for_create`), `backend_rust/src/schemas.rs` (`AssetOut` gains `warnings`)
- Modify: `backend_rust/src/services/identity.rs` (a `priceability` probe)
- Test: `backend_rust/tests/identity_write_test.rs` (new), `backend_rust/tests/pricing_outage_test.rs` (the probe's two arms)

**Interfaces:**
- Consumes: `classify_chart_failure` (`services/currency_service.rs:434`), `CurrencyService`.
- Produces: `pub enum Priceability { Priced, UnknownSymbol, ProviderDown }` and `pub async fn priceability(svc: &CurrencyService, asset_id: i64, symbol: &str, isin: Option<&str>, pool: &DbPool) -> Priceability` in `services/identity.rs`; `AssetOut.warnings: Vec<String>`.

- [ ] **Step 1: Write the failing tests**

```rust
// tests/identity_write_test.rs
mod common;
use backend_rust::services::identity::{FakeResolver, ResolveOutcome};
use common::{build_rocket_with_identity, db_with_user};

#[rocket::async_test]
async fn a_human_venue_is_stored_as_human() {
    // D3 of the identity spec becomes reachable here: until this slice nothing could write
    // source='human', so the precedence rule protected a state nobody could create.
    let (pool, uid) = db_with_user("write-human").await;
    let pid = common::seed_portfolio(&pool, uid, "P", "EUR").await;
    let resolver = FakeResolver::new(vec![(vec!["IE00BK5BZW86"], ResolveOutcome::Resolved {
        provider_symbol: "VWCE.DE".into(), ticker: Some("VWCE".into()),
        name: Some("Vanguard FTSE All-World".into()), security_type: Some("ETF".into()),
    })]);
    let client = rocket::local::asynchronous::Client::tracked(
        build_rocket_with_identity(pool.clone(), uid, resolver),
    ).await.unwrap();

    let resp = client.post(format!("/api/portfolios/{pid}/assets"))
        .header(common::session_header())
        .json(&serde_json::json!({
            "symbol": "VWCE", "name": "Vanguard FTSE All-World", "asset_type": "ETF",
            "sector": null, "currency": "EUR",
            "isin": "IE00BK5BZW86", "exchange": "XETR"
        }))
        .dispatch().await;
    assert_eq!(resp.status(), rocket::http::Status::Ok);

    let (source, provider_symbol): (String, String) = sqlx::query_as(
        "SELECT i.source, i.provider_symbol FROM asset_pricing_identity i
           JOIN assets a ON a.id = i.asset_id WHERE a.portfolio_id = $1")
        .bind(pid).fetch_one(&pool).await.unwrap();
    assert_eq!(source, "human", "the venue came from the request");
    assert_eq!(provider_symbol, "VWCE.DE");
}

#[rocket::async_test]
async fn a_client_cannot_supply_the_provider_symbol() {
    // The mutation test D3 owes: this must fail if the field ever starts being honoured.
    let (pool, uid) = db_with_user("write-echo").await;
    let pid = common::seed_portfolio(&pool, uid, "P", "EUR").await;
    let resolver = FakeResolver::always(ResolveOutcome::NoUniversalId);
    let client = rocket::local::asynchronous::Client::tracked(
        build_rocket_with_identity(pool.clone(), uid, resolver),
    ).await.unwrap();

    let resp = client.post(format!("/api/portfolios/{pid}/assets"))
        .header(common::session_header())
        .json(&serde_json::json!({
            "symbol": "VWCE", "name": "Vanguard", "asset_type": "ETF", "sector": null,
            "currency": "EUR", "isin": "IE00BK5BZW86", "exchange": "XETR",
            "provider_symbol": "ATTACKER.PWN"
        }))
        .dispatch().await;
    assert_eq!(resp.status(), rocket::http::Status::Ok);

    let stored: Vec<(String,)> = sqlx::query_as(
        "SELECT i.provider_symbol FROM asset_pricing_identity i
           JOIN assets a ON a.id = i.asset_id WHERE a.portfolio_id = $1")
        .bind(pid).fetch_all(&pool).await.unwrap();
    assert!(
        stored.iter().all(|(s,)| s != "ATTACKER.PWN"),
        "a client-supplied provider symbol reached the identity table: {stored:?}"
    );
}
```

And in `tests/pricing_outage_test.rs`, two cases pinning the probe's arms — `UnknownSymbol` warns and creates, `ProviderDown` warns nothing and creates — using the existing `test_provider` seam that file already drives (it is the one that can make Yahoo answer a 404 envelope and a 500 separately).

- [ ] **Step 2: Run to watch them fail**

Run: `cd backend_rust && cargo test --test identity_write_test`
Expected: FAIL on `source`, which is `isin+venue` for both cases today.

- [ ] **Step 3: Implement**

In `services/identity.rs`:

```rust
/// Whether one provider call can price this symbol — the roadmap's "can this be priced?",
/// reduced to the three answers `classify_chart_failure` can already tell apart.
///
/// Advisory by construction: a caller may warn on `UnknownSymbol` and must ignore
/// `ProviderDown`, because "the provider had a bad minute" is not a fact about the asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priceability {
    Priced,
    UnknownSymbol,
    ProviderDown,
}

/// `get_price` is post-split and asset-keyed (`currency_service.rs:830`), so the probe runs
/// **after** the asset row exists — which is why it is a call at the end of `create_asset`,
/// not part of the resolution beside it. `PricingError` has two variants (`:374`) and the
/// split between them is exactly the one this needs: `NoData` is what
/// `classify_chart_failure` answers for a not-found envelope, `ProviderUnavailable` for a
/// provider that could not be asked.
pub async fn priceability(
    svc: &crate::services::currency_service::CurrencyService,
    asset_id: i64,
    symbol: &str,
    isin: Option<&str>,
    pool: &crate::db::DbPool,
) -> Priceability {
    use crate::services::currency_service::PricingError;
    match svc.get_price(asset_id, symbol, isin, pool).await {
        Ok(_) => Priceability::Priced,
        Err(PricingError::NoData) => Priceability::UnknownSymbol,
        Err(PricingError::ProviderUnavailable(_)) => Priceability::ProviderDown,
    }
}
```

In `resolve_for_create`, the venue's provenance decides `source` (it already does) — the change is that `create_asset` now passes nothing extra and `AssetOut` carries `warnings`, so:

```rust
    // Resolved before the connection, as before. The `source` is decided by where the venue
    // came from: a request that stated one is a human's choice (D3), and it outranks any
    // later automated resolve for the life of the row.
    let identity = resolve_for_create(resolver, &asset).await;

    // The roadmap's check, at the only place it is cheap: one provider call per asset that is
    // actually being created, never one per previewed row. It cannot refuse the create - an
    // import proceeds when the provider is down (§7) - so its whole output is a sentence.
    //
    // After the commit, and by asset id, because `get_price` is asset-keyed now and the row
    // it needs is the one just written. A probe inside the transaction would hold a pool
    // connection across a network call, which is the rule this handler already states above.
    let mut warnings = Vec::new();
    let probe_symbol = identity
        .as_ref()
        .map(|i| i.provider_symbol.clone())
        .unwrap_or_else(|| res.symbol.clone());
    match priceability(
        currency_service.inner().as_ref(),
        res.id,
        &probe_symbol,
        res.isin.as_deref(),
        pool.inner(),
    )
    .await
    {
        Priceability::UnknownSymbol => warnings.push(format!(
            "the pricing provider does not know {probe_symbol}: reports will fail to price this \
             asset until it is renamed or re-resolved"
        )),
        Priceability::Priced | Priceability::ProviderDown => {}
    }
```

Add `warnings` to `AssetOut` (`#[serde(default)] pub warnings: Vec<String>`), populate it in both `create_asset` and `update_asset`, and set it empty everywhere else `AssetOut` is constructed.

- [ ] **Step 4: Run the suites**

Run: `cd backend_rust && cargo test --test identity_write_test --test pricing_outage_test --test transactions_test --test openapi_test`
Expected: pass. `openapi_test` will demand `AssetOut.warnings` be described — add it.

- [ ] **Step 5: Commit**

```bash
git add src/api_routes/transactions.rs src/schemas.rs src/services/identity.rs \
        tests/identity_write_test.rs tests/pricing_outage_test.rs ../docs/openapi/openapi.json
git commit -m "feat(assets): a human's venue is stored as a human's, and the asset is probed once

The create path resolves from (isin, exchange) and writes source='human' when the request
stated the venue - the first thing in this application that can create the state the
identity spec's D3 gives precedence to.

The priceability probe is one provider call per created asset, through the seam that can
tell 'the provider has never heard of this' from 'the provider is down'. It warns and never
refuses: an import proceeds when a third party is having a bad minute."
```

---

### Task 5: The venue edit

**Files:**
- Modify: `backend_rust/src/schemas.rs` (`AssetUpdate`), `backend_rust/src/api_routes/transactions.rs` (`update_asset`)
- Test: `backend_rust/tests/transactions_test.rs` (the file that already tests this route at `:277`)

**Interfaces:**
- Produces: `AssetUpdate { currency: String, isin: Option<String>, exchange: Option<String> }`; the route re-resolves and upserts `source='human'`.

- [ ] **Step 1: Write the failing tests**

```rust
#[rocket::async_test]
async fn a_venue_edit_re_resolves_and_is_stored_as_a_human_choice() {
    let (pool, uid) = db_with_user("venue-edit").await;      // existing helper in this file
    let (pid, aid) = common::seed_asset_for_edit(&pool, uid, "GTQ1").await;
    let resolver = FakeResolver::new(vec![(vec!["IE00BK5BZW86"], ResolveOutcome::Resolved {
        provider_symbol: "VWCE.DE".into(), ticker: Some("VWCE".into()),
        name: Some("Vanguard".into()), security_type: Some("ETF".into()),
    })]);
    let client = rocket::local::asynchronous::Client::tracked(
        build_rocket_with_identity(pool.clone(), uid, resolver)).await.unwrap();

    let resp = client.patch(format!("/api/portfolios/{pid}/assets/{aid}"))
        .header(common::session_header())
        .json(&serde_json::json!({"currency": "EUR", "isin": "IE00BK5BZW86", "exchange": "XETR"}))
        .dispatch().await;
    assert_eq!(resp.status(), rocket::http::Status::Ok);

    let (source, provider_symbol, exchange): (String, String, Option<String>) = sqlx::query_as(
        "SELECT i.source, i.provider_symbol, a.exchange
           FROM asset_pricing_identity i JOIN assets a ON a.id = i.asset_id WHERE a.id = $1")
        .bind(aid).fetch_one(&pool).await.unwrap();
    assert_eq!(source, "human");
    assert_eq!(provider_symbol, "VWCE.DE");
    assert_eq!(exchange.as_deref(), Some("XETR"), "the venue is stored on the asset too");
}

#[rocket::async_test]
async fn a_body_that_tries_to_rename_the_symbol_is_refused_or_ignored() {
    // `symbol` stays out of the payload (spec §7). `AssetUpdate` has no such field, so serde
    // ignores it - and this test says so out loud, so adding the field breaks it.
    let (pool, uid) = db_with_user("venue-rename").await;
    let (pid, aid) = common::seed_asset_for_edit(&pool, uid, "GTQ1").await;
    let client = rocket::local::asynchronous::Client::tracked(
        build_rocket_with_identity(pool.clone(), uid, FakeResolver::always(ResolveOutcome::NoUniversalId))
    ).await.unwrap();

    let resp = client.patch(format!("/api/portfolios/{pid}/assets/{aid}"))
        .header(common::session_header())
        .json(&serde_json::json!({"currency": "EUR", "symbol": "VWCE"}))
        .dispatch().await;
    assert_eq!(resp.status(), rocket::http::Status::Ok);
    let (symbol,): (String,) = sqlx::query_as("SELECT symbol FROM assets WHERE id = $1")
        .bind(aid).fetch_one(&pool).await.unwrap();
    assert_eq!(symbol, "GTQ1", "a rename must not be possible through this route");
}

#[rocket::async_test]
async fn a_junk_venue_on_patch_is_a_400_not_a_500() {
    let (pool, uid) = db_with_user("venue-junk").await;
    let (pid, aid) = common::seed_asset_for_edit(&pool, uid, "GTQ1").await;
    let client = rocket::local::asynchronous::Client::tracked(
        build_rocket_with_identity(pool, uid, FakeResolver::always(ResolveOutcome::NoUniversalId))
    ).await.unwrap();
    let resp = client.patch(format!("/api/portfolios/{pid}/assets/{aid}"))
        .header(common::session_header())
        .json(&serde_json::json!({"currency": "EUR", "exchange": "nope"}))
        .dispatch().await;
    // `normalise_mic` upper-cases then validates; `nope` is not a MIC.
    assert_eq!(resp.status(), rocket::http::Status::BadRequest);
}
```

- [ ] **Step 2: Run to watch them fail**

Run: `cd backend_rust && cargo test --test transactions_test venue`
Expected: FAIL — `isin`/`exchange` are not fields of `AssetUpdate` (serde ignores them, so the assertions on `source` fail).

- [ ] **Step 3: Implement**

```rust
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct AssetUpdate {
    pub currency: String,
    /// Optional: an absent field means "unchanged", which is why these are `Option` and
    /// `currency` is not. `symbol` is deliberately absent — the bundle is label-keyed, so a
    /// rename changes how a future restore matches price rows (§7).
    #[serde(default)]
    pub isin: Option<String>,
    #[serde(default)]
    pub exchange: Option<String>,
}
```

In `update_asset`, before the `UPDATE`:

```rust
    // A venue is a human decision, so it is resolved and written the same way a create's is:
    // by the server, stored as `source='human'`. A junk MIC is a 400 here for the same reason
    // it is on create — the column's CHECK would otherwise surface it as a 500.
    let exchange = match update.exchange.as_deref() {
        Some(raw) => Some(normalise_mic(raw).map_err(|_| Status::BadRequest)?.ok_or(Status::BadRequest)?),
        None => None,
    };
    let isin = update.isin.as_ref().map(|s| s.trim().to_ascii_uppercase()).filter(|s| !s.is_empty());

    let mut tx = pool.inner().begin().await.map_err(|_| Status::InternalServerError)?;
    if let Some(venue) = &exchange {
        sqlx::query("UPDATE assets SET exchange = $1 WHERE id = $2 AND portfolio_id = $3")
            .bind(venue).bind(asset_id).bind(portfolio_id).execute(&mut *tx).await
            .map_err(|_| Status::InternalServerError)?;
        if let Some(isin) = &isin {
            sqlx::query("UPDATE assets SET isin = $1 WHERE id = $2 AND portfolio_id = $3")
                .bind(isin).bind(asset_id).bind(portfolio_id).execute(&mut *tx).await
                .map_err(|_| Status::InternalServerError)?;
        }
        let create = crate::schemas::AssetCreate {
            symbol: String::new(), name: String::new(), asset_type: String::new(), sector: None,
            currency: update.currency.clone(), isin: isin.clone().unwrap_or_default(),
            exchange: venue.clone(),
        };
        if let Some(resolution) = resolve_for_create_for_edit(resolver, &create).await {
            crate::services::assets::upsert_identity(&mut tx, asset_id, &resolution).await
                .map_err(|_| Status::InternalServerError)?;
        }
    }
    tx.commit().await.map_err(|_| Status::InternalServerError)?;
```

`seed_asset_for_edit` is one line over the two existing helpers — `seed_portfolio(pool, uid, "P",
"EUR")` then `seed_asset(pool, pid, symbol, symbol)`, returning `(pid, aid)`. An asset with no
identity row is exactly what a venue edit is for, so there is no third fixture to invent.

`resolve_for_create` is private and takes an `AssetCreate`; either widen its visibility to `pub(crate)` and build the minimal `AssetCreate` above, or extract a `resolve_for_pair(resolver, isin, mic)` that both call. **Prefer the extraction** — it is the same three lines and does not leave a struct with four empty strings as a calling convention.

The handler also needs `resolver: &State<Arc<dyn IdentityResolver>>` added to its signature.

- [ ] **Step 4: Run the shell/keyword gates the access script applies**

Run: `cd backend_rust && cargo test --test transactions_test && bash scripts/check_access_gate.sh && cargo sqlx prepare --check -- --all-targets`
Expected: pass. `check_access_gate.sh` needs `require*` before the new `UPDATE ... WHERE id = $2` — the handler's existing `require_asset_in(...)` already satisfies Rule B because it precedes it.

- [ ] **Step 5: Commit**

```bash
git add src/schemas.rs src/api_routes/transactions.rs tests/transactions_test.rs tests/common/mod.rs
git commit -m "feat(assets): PATCH takes a venue, and re-resolves from it

This is the fix path for a stored ticker that was never a provider symbol - the row that
started the investigation. The venue is a human decision, so it is resolved server-side and
stored as source='human'.

symbol stays out of the payload. The reason changed when the price tables did - asset_prices
is keyed by asset now, so a rename no longer detaches history - but the bundle is still
label-keyed, so a rename still changes what a restore matches."
```

---

### Task 6: Staging resolves at stage time

**Files:**
- Modify: `backend_rust/src/agent/staging.rs` (`stage`, `render_preview`, `apply_with_resolver`), `backend_rust/src/api_routes/staged_batches.rs` (`create_batch` passes the resolver)
- Test: `backend_rust/tests/staging_test.rs`, `backend_rust/tests/staged_batches_route_test.rs`, `backend_rust/tests/apply_test.rs`

**Interfaces:**
- Consumes: `resolve_batch` (Task 2).
- Produces: `stage(pool, user_id, proposal, ttl_minutes, resolution: Option<&BatchResult>)` — the new parameter is the pre-pass's output, computed by the caller because staging is where a `&PgPool` and no resolver exists; `render_preview` gains a `"resolution"` array.

- [ ] **Step 1: Write the failing tests**

```rust
// tests/staging_test.rs
#[tokio::test]
async fn staging_with_the_provider_down_still_stages_and_says_so() {
    // The behaviour change §6 names: staging acquired a provider dependency, and it must not
    // acquire a refusal. Every row says unverified; the batch exists and is approvable.
    let (pool, uid) = db_with_user("stage-down").await;
    let pid = common::seed_portfolio(&pool, uid, "P").await;
    let resolver = FakeResolver::always(ResolveOutcome::ProviderDown);
    let items = vec![ItemRequest { client_ref: "a".into(), isin: "IE00BK5BZW86".into(), exchange: "XETR".into() }];
    let batch = resolve_batch(&pool, &resolver, &items).await.unwrap();
    let staged = staging::stage_with_resolution(&pool, uid, &proposal_for(pid), 30, Some(&batch)).await.unwrap();

    let (preview,): (serde_json::Value,) =
        sqlx::query_as("SELECT preview FROM agent_staged_batch WHERE handle = $1")
            .bind(&staged.handle).fetch_one(&pool).await.unwrap();
    let rows = preview["resolution"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["kind"], "provider_down");
}

#[tokio::test]
async fn approve_re_resolves_only_the_rows_that_were_unverified() {
    // The second chance, without re-asking anything already answered.
}
```

- [ ] **Step 2: Run to watch them fail**

Run: `cd backend_rust && cargo test --test staging_test staging_with_the_provider_down`
Expected: FAIL — `stage_with_resolution` does not exist.

- [ ] **Step 3: Implement**

- Add `stage_with_resolution(pool, user_id, proposal, ttl_minutes, resolution: Option<&BatchResult>)`; keep `stage` as a thin wrapper passing `None`, so every existing caller (and every existing test) is untouched.
- `render_preview(proposal, resolution: Option<&BatchResult>)` adds one key when a resolution is present:

```rust
    if let Some(batch) = resolution {
        // What each row resolved to, in the preview rather than after the approval: the
        // reviewer must see what the importer sees (§6). Per item, because a provider that
        // failed on three rows did not fail on the other fifty-seven.
        preview["resolution"] = serde_json::json!(batch.items.iter().map(|r| serde_json::json!({
            "client_ref": r.client_ref,
            "kind": kind_of(&r.outcome),
            "provider_symbol": provider_symbol_of(&r.outcome),
            "rule": rule_of(&r.outcome),
            "candidates": candidates_of(&r.outcome),
        })).collect::<Vec<_>>());
        preview["resolution_summary"] = serde_json::json!({
            "resolved": batch.resolved,
            "unverified": batch.unverified,
            "provider_status": status_str(batch.provider_status),
        });
    }
```

(`kind_of`, `provider_symbol_of`, `rule_of`, `candidates_of`, `status_str` are four one-line `match` helpers in the same module; write them rather than inlining the matches twice.)

- In `apply_with_resolver`, before its existing advisory pre-pass, read the stored preview's unresolved `client_ref`s and resolve **only those**; everything else uses the identity the stage-time pass recorded (it is already in the payload, so no table read is needed for those rows).
- In `api_routes/staged_batches.rs`, `create_batch` runs `resolve_batch` over the proposal's assets (`client_ref` = the asset's symbol, which is unique within a proposal by `validate`) and passes the result to `stage_with_resolution`.

- [ ] **Step 4: Run the three staging suites**

Run: `cd backend_rust && cargo test --test staging_test --test staged_batches_route_test --test apply_test`
Expected: pass, including every pre-existing case, because `stage` still behaves exactly as before when no resolution is supplied.

- [ ] **Step 5: Commit**

```bash
git add src/agent/staging.rs src/api_routes/staged_batches.rs tests/staging_test.rs \
        tests/staged_batches_route_test.rs tests/apply_test.rs
git commit -m "feat(staging): the batch resolves when it is staged, not when it is approved

A reviewer approving a batch could not see what any row resolved to, because resolution ran
in an advisory pre-pass during apply - after the human had already said yes. The stored
preview now carries per-row outcomes, and approve re-resolves only what came back unverified.

Staging gained a provider dependency and did not gain a refusal: a provider that is down
stages everything and marks every row unverified. stage() with no resolution is unchanged,
which is what keeps the existing callers and their tests honest."
```

---

### Task 7: The picker

**Files:**
- Create: `frontend/src/components/ListingPicker.tsx`
- Modify: `frontend/src/components/CsvImportModal.tsx`
- Test: `frontend/src/test/components/ListingPicker.test.tsx`, `frontend/src/test/components/CsvImportModal.integration.test.tsx`

**Interfaces:**
- Produces: `<ListingPicker candidates={Candidate[]} onPick={(c: Candidate) => void} />`, where `Candidate = { provider_symbol: string; exch_code: string; name: string }` — the wire shape from Task 3's `CandidateDto`.
- The CSV modal gains `isin` and `exchange` as mappable columns and calls `POST /api/assets/resolve-identity` once, on entering the review step.

- [ ] **Step 1: Write the failing tests**

```tsx
// ListingPicker.test.tsx
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import ListingPicker from '../../components/ListingPicker';

const twoListings = [
  { provider_symbol: 'VWCE.DE', exch_code: 'GER', name: 'Vanguard FTSE All-World' },
  { provider_symbol: 'VWCE.MI', exch_code: 'MIL', name: 'Vanguard FTSE All-World' },
];

it('shows both listings apart, because their names are identical', () => {
  render(<ListingPicker candidates={twoListings} onPick={() => {}} />);
  expect(screen.getAllByText('Vanguard FTSE All-World')).toHaveLength(2);
  expect(screen.getByText('VWCE.DE')).toBeInTheDocument();
  expect(screen.getByText('VWCE.MI')).toBeInTheDocument();
});

it('hands back a venue, and never a provider symbol as the label', async () => {
  const onPick = vi.fn();
  render(<ListingPicker candidates={twoListings} onPick={onPick} />);
  await userEvent.click(screen.getByRole('button', { name: /VWCE\.MI/ }));
  // The whole point of D3: what travels to the server is the MIC, not 'VWCE.MI'.
  expect(onPick).toHaveBeenCalledWith(expect.objectContaining({ exch_code: 'MIL' }));
  expect(onPick.mock.calls[0][0]).not.toHaveProperty('symbol');
});
```

- [ ] **Step 2: Run to watch them fail**

Run: `cd frontend && npm test -- ListingPicker`
Expected: FAIL — no such module.

- [ ] **Step 3: Implement**

```tsx
/** One listing per row, keyed by the provider's own exchange code.
 *
 * Two listings of one fund have identical names — that is not a bug in the data, it is what
 * a fund quoted in six venues looks like — so the ticker and the venue are what tell them
 * apart. The value handed back is the venue (`exch_code`), because a human choosing a listing
 * is choosing where it trades, and the provider symbol is derived server-side from that.
 */
export type Candidate = { provider_symbol: string; exch_code: string; name: string };

export default function ListingPicker({ candidates, onPick }: {
  candidates: Candidate[];
  onPick: (c: Candidate) => void;
}) {
  if (candidates.length === 0) return null;
  return (
    <ul className="listing-picker">
      {candidates.map((c) => (
        <li key={c.provider_symbol}>
          <button type="button" onClick={() => onPick(c)}>
            <span className="listing-symbol">{c.provider_symbol}</span>{' '}
            <span className="listing-venue">{c.exch_code}</span>{' '}
            <span className="listing-name">{c.name}</span>
          </button>
        </li>
      ))}
    </ul>
  );
}
```

In `CsvImportModal.tsx`: add `isin` and `exchange` to the mappable targets, and in the step that leads to review, build the request from the mapped rows and `apiFetch('/api/assets/resolve-identity', { method: 'POST', body: JSON.stringify({ items }) })`. Render per row: `resolved` → "resolve to `provider_symbol` (rule)"; `ambiguous` → `<ListingPicker>`; `no_universal_id` / `unknown_symbol` → "will be priced by its label"; `rate_limited` / `provider_down` → **"unverified — retry in Ns"**, using `retry_after_seconds`. The create POST keeps sending only `isin` and `exchange` (never a `provider_symbol`), which is already true because `AssetCreate` has no such field.

- [ ] **Step 4: Run the frontend gates**

Run: `cd frontend && npm test -- ListingPicker CsvImportModal && npm run lint`
Expected: pass.

- [ ] **Step 5: Commit**

```bash
git add src/components/ListingPicker.tsx src/components/CsvImportModal.tsx \
        src/test/components/ListingPicker.test.tsx src/test/components/CsvImportModal.integration.test.tsx
git commit -m "feat(frontend): the import preview shows what each row resolved to

An ambiguous ISIN now offers its listings instead of silently taking the first, and the value
that travels back is the venue - a human choosing a listing is choosing where it trades. An
unverified row says so, with the retry the provider asked for, rather than looking resolved."
```

---

### Task 8: Gates, artifacts, and the record

**No commit of code; this is the gate run and the documents that move with it.**

- [ ] **Step 1: All twelve gates, in `AGENTS.md`'s order**

```bash
cd backend_rust
sqlx migrate run --no-dotenv
cargo sqlx prepare --check -- --all-targets
cargo test
bash scripts/check_access_gate.sh
bash scripts/check_pricing_seam.sh
bash scripts/check_no_symbol_pricing.sh
bash scripts/check_backup_portability.sh
bash scripts/check_upload_path.sh
bash scripts/check_migrations.sh
bash scripts/check_sqlx_cache.sh
cargo clippy --all-targets
cargo build --release
```

- [ ] **Step 2: The two artifacts that must have moved, and the one that must not**

```bash
git diff --stat $(git merge-base origin/main HEAD)..HEAD -- docs/openapi/openapi.json   # must move
git diff --stat $(git merge-base origin/main HEAD)..HEAD -- docs/backup-schema/v2.json # must not
git diff --stat $(git merge-base origin/main HEAD)..HEAD -- "backend_rust/migrations/*" # must not: no migration (spec §8)
```

- [ ] **Step 3: The runbook line the cap owes**

In `docs/postgres-cutover.md`, under the pre-flight audits table: a reimport of an existing database is `--reresolve-identity --apply`, not the import preview — the preview caps at 100 rows and a paced HTTP walk would die at nginx first.

- [ ] **Step 4: Spec and register**

- `docs/superpowers/specs/2026-12-05-import-identity-resolution-design.md`: its **Status** line becomes implemented, and §11 R1/R2/R3 are answered or carried forward explicitly.
- `docs/superpowers/specs/2026-12-01-pricing-identity-design.md` §14: O10's row says implemented; §6 says where the endpoint landed and that its currency half is deferred.

---

## Self-Review

**Spec coverage.** §4 → Tasks 1–3 (§4.1 contract = Task 3, §4.2 table-first = Task 2, §4.3 budget = Tasks 1+3, §4.4 outage = Tasks 2+3). §5.1 → Task 4. §5.2 (probe) → Task 4. §6 → Task 6. §7 (venue edit) → Task 5. §8 (artifacts) → Task 3 Step 4 and Task 8 Step 2. §9's test table → distributed to the owning tasks. §2.3's deferral → Task 8 Step 4 records it in the register, so it cannot be rediscovered as an omission. §11 R1/R2/R3 → Task 8 Step 4.

**Placeholders.** None of the forbidden forms. Two values are computed rather than copied, and say so: the route inventory's `None`-count (Task 3 Step 4) and `IdentityResolver`'s exact `Resolved` field names (Task 2 Step 3, with the file and line to read them from).

**Type consistency.** `ItemRequest`/`ItemOutcome`/`ItemResult`/`BatchResult`/`BatchError`/`ProviderStatus`/`MAX_ITEMS`/`provider_requests` are defined in Task 2 and used with those names in Tasks 3 and 6. `Priceability` is defined in Task 4 and used only there. `Candidate` is the resolver's type (§Task 2) and `CandidateDto` its wire twin (Task 3); the frontend's `Candidate` is the same three fields — the same name for the same shape, deliberately. `stage_with_resolution` keeps `stage` as its wrapper so no existing caller changes. Fixtures use the two signatures that already exist (`seed_portfolio(pool, owner_id, name, currency)`, `seed_asset(pool, portfolio_id, symbol, name)`) plus the three this plan adds: `seed_asset_identity`, `seed_identity`, `seed_asset_for_edit`.

**Review Focus coverage.** 1 → Task 2 `a_row_with_no_isin_is_an_outcome_not_a_refusal`, Task 3's 400/422 test. 2 → Task 2 `a_mixed_batch_keeps_the_rows_that_resolved`, Task 3's 200-with-unverified test. 3 → Task 2 `a_junk_venue_is_named_rather_than_stored`, Task 5's PATCH case. 4 → Task 2 `the_table_is_read_before_the_provider` (asserts a call count, not a timing). 5 → Task 2 `one_isin_twice_costs_one_job_and_answers_both_rows`.

**One sequencing note for the executor.** Task 3 cannot be green without Task 1's budget state, and Task 6's tests import Task 2's types. The order is the dependency order: 1 → 2 → 3 → {4, 5} → 6 → 7 → 8. Tasks 4 and 5 are independent of each other and of 6.
