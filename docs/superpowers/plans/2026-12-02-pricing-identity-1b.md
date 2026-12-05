# Slice 1b — Consume Identity — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Status: executed — shipped 2026-12-03** as `a9b2371..27d1789` on `docs/pricing-identity-spec`.
The checkboxes below were never ticked while the work was being done, so they read as outstanding
when they are not; they were left as written rather than reconstructed after the fact.

**Goal:** Make the price path ask for the **resolved** provider symbol instead of `assets.symbol`, with the label as the fallback when nothing is resolved — so a cached or requested price names the instrument it actually is, and a stale resolution cannot silently price a different company.

**Architecture:** One new read helper loads `asset_id → provider_symbol` for a whole portfolio in a single query; every price, rate and split-sync call site resolves through it and falls back to the label when there is no row. `stats_engine` keeps its maps keyed by the label and changes only what it **fetches by**, so no consumer of those maps moves. A static gate then fails the build if a call site goes back to passing `asset.symbol` directly.

**Tech Stack:** Rust (Rocket 0.5, SQLx 0.8, Postgres 18), bash for the gate.

**Spec:** `docs/superpowers/specs/2026-12-01-pricing-identity-design.md` — read §5.4 (the inventory and the fallback rule), §9 (the 1b block), §13 slice 1b, and §14 O9 (no TTL: a resolution never expires, so nothing here re-resolves).

## Global Constraints

- **No schema change.** `0007` is already applied; 1b reads `asset_pricing_identity` and writes nothing to it.
- **The fallback is mandatory.** No row for an asset means *price by its label*, exactly as today. Absence of a resolution is a cache miss, never a failure — no new `PricingError` variant, no new §7 outcome, and the WARN-and-continue paths at `analytics.rs:187-196` and `stats_engine.rs:199` keep their behaviour.
- **`assets.symbol` stays the label.** It is what the UI prints, what `historical_prices` rows are keyed by in this slice, and what `stats_engine`'s maps are keyed by.
- **One identity read per request, not per asset.** `build_tax_report` and `compute_performance` are hit on every portfolio open (`analytics.rs:169-172` says so); an N+1 here is a regression on the hottest path in the app.
- **No backoff work in this slice.** §5.3's `Retry-After` gap is recorded in the spec as the caller's job; 1b makes one batched read and no resolver calls.
- **Eleven backend gates** pass at every commit, in `AGENTS.md`'s order.

## Review Focus

1. **An asset with no identity row prices exactly as it did before** — same number, same fallback, same WARN. → Task 1, Task 3.
2. **A resolved asset's price comes from the provider symbol, and the series is still keyed by the label** — a `stats_engine` map that gets re-keyed would silently zero every series. → Task 4.
3. **The gate cannot be satisfied by a vacuous pass** — it must fail on a reintroduced `asset.symbol` call site, and it must not fire on the legitimate fallback. → Task 5.
4. **Split sync asks for the right instrument** — it takes `&Asset` today and builds a URL from `asset.symbol`; a half-done signature change leaves it pricing the label. → Task 2.
5. **Nothing in 1b writes identity.** A read-path slice that starts upserting is 1a's job done twice. → every task.

---

## File Structure

| File | Responsibility | Task |
| --- | --- | --- |
| `backend_rust/src/services/identity.rs` | `provider_symbols_for` — the batched read + fallback helper | 1 |
| `backend_rust/src/services/currency_service.rs` | `sync_splits_for_asset` signature | 2 |
| `backend_rust/src/api_routes/analytics.rs` | the three price call sites | 3 |
| `backend_rust/src/engines/stats_engine.rs` | fetch-by-provider, key-by-label | 4 |
| `backend_rust/scripts/check_no_symbol_pricing.sh` | the gate | 5 |
| `.github/workflows/ci.yml`, `AGENTS.md`, `docs/auth-testing.md` | wiring the gate into the three registers | 5 |
| `backend_rust/tests/no_symbol_pricing_test.rs` | the gate's mutation test | 5 |

---

### Task 1: The batched identity read, with the fallback in one place

**Spec:** §5.4's fallback rule.

**Files:**
- Modify: `backend_rust/src/services/identity.rs`
- Test: `backend_rust/src/services/identity.rs` (`mod tests`) and `backend_rust/tests/write_seam_test.rs`

**Interfaces:**
- Produces: `pub async fn provider_symbols_for(pool: &PgPool, asset_ids: &[i64]) -> HashMap<i64, String>`. Later tasks call only this; nothing else reads `asset_pricing_identity` on the read path.

- [ ] **Step 1: Write the failing tests**

```rust
    #[tokio::test]
    async fn a_portfolio_with_no_resolutions_reads_as_empty() {
        // The fallback lives at the call site, not here: an empty map means "ask for the
        // label", which is exactly today's behaviour. Returning the label from this function
        // would hide the distinction a gate and a reviewer both need to see.
        let (pool, user) = crate::test_db::test_pool("identity_empty").await;
        let port = crate::test_db::seed_portfolio(&pool, user, "P", "EUR").await;
        let a = crate::test_db::seed_asset(&pool, port, "AAA", "A").await;
        assert!(provider_symbols_for(&pool, &[a]).await.is_empty());
    }

    #[tokio::test]
    async fn one_query_returns_every_resolution_it_was_asked_for() {
        let (pool, user) = crate::test_db::test_pool("identity_many").await;
        let port = crate::test_db::seed_portfolio(&pool, user, "P", "EUR").await;
        let a = crate::test_db::seed_asset(&pool, port, "AAA", "A").await;
        let b = crate::test_db::seed_asset(&pool, port, "BBB", "B").await;
        sqlx::query("INSERT INTO asset_pricing_identity (asset_id, provider, provider_symbol, source)
                     VALUES ($1,'openfigi','AAA.DE','isin+venue'), ($2,'openfigi','BBB.AS','isin+venue')")
            .bind(a).bind(b).execute(&pool).await.unwrap();

        let got = provider_symbols_for(&pool, &[a, b]).await;
        assert_eq!(got.get(&a).map(String::as_str), Some("AAA.DE"));
        assert_eq!(got.get(&b).map(String::as_str), Some("BBB.AS"));
    }

    #[tokio::test]
    async fn an_empty_request_issues_no_query() {
        let (pool, _) = crate::test_db::test_pool("identity_none").await;
        assert!(provider_symbols_for(&pool, &[]).await.is_empty());
    }
```

- [ ] **Step 2: Run and watch them fail to compile**

Run: `cd backend_rust && cargo test --lib services::identity::tests::one_query`
Expected: FAIL — `provider_symbols_for` is not defined.

- [ ] **Step 3: Implement it**

```rust
/// The provider symbols for a batch of assets, keyed by `asset_id`.
///
/// **Absence means "no resolution", not "no price".** Callers fall back to `assets.symbol`
/// (§5.4), so an empty map is the ordinary state for every asset imported before 1a and for
/// every CSV-imported asset, which has no ISIN to resolve from. This function deliberately
/// does not substitute the label: a reader must be able to tell "resolved" from "fell back",
/// and the gate in `check_no_symbol_pricing.sh` depends on that distinction being visible at
/// the call site.
///
/// One query per call. `build_tax_report` and `compute_performance` both run per portfolio
/// open, so a per-asset read here would be an N+1 on the hottest path in the app.
pub async fn provider_symbols_for(pool: &PgPool, asset_ids: &[i64]) -> HashMap<i64, String> {
    if asset_ids.is_empty() {
        return HashMap::new();
    }
    // `provider_symbol` is written in the price provider's dialect (§5.1), which is what the
    // price path needs. There is one row per (asset, provider); 1a writes only `openfigi`.
    sqlx::query_as::<_, (i64, String)>(
        "SELECT asset_id, provider_symbol FROM asset_pricing_identity
          WHERE asset_id = ANY($1)",
    )
    .bind(asset_ids)
    .fetch_all(pool)
    .await
    .map(|rows| rows.into_iter().collect())
    .unwrap_or_else(|e| {
        // A failed read is a missing cache, not a failed report: the fallback is the label,
        // and refusing here would turn a database hiccup into a pricing outage.
        eprintln!("WARN: could not read pricing identity: {e}");
        HashMap::new()
    })
}
```

- [ ] **Step 4: Run the tests**

Run: `cargo test --lib services::identity`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/services/identity.rs
git commit -m "feat(identity): one batched read for the price path's provider symbols

Absence means 'no resolution', not 'no price': the fallback to assets.symbol lives at the call
site so a reader and the gate can both see which branch ran. A failed read degrades to an empty
map for the same reason — a cache miss must not become a report failure."
```

---

### Task 2: Split sync takes a symbol, not an asset

**Spec:** §5.4's `sync_splits_for_asset` row.

**Files:**
- Modify: `backend_rust/src/services/currency_service.rs:960-963`, `:1025-1028`
- Modify: `backend_rust/src/api_routes/analytics.rs:270`
- Modify: `backend_rust/tests/split_sync_throttle_test.rs:176,185,207` and the in-file test at `currency_service.rs:1635`

**Interfaces:**
- Produces: `pub async fn sync_splits_for_asset(&self, symbol: &str, asset_id: i64, pool: &DbPool) -> Result<usize>`. It keeps `asset_id` because the sync throttle and the split cache are keyed by asset, and the symbol because the chart URL needs the provider's spelling.

- [ ] **Step 1: Write the failing test**

In `tests/split_sync_throttle_test.rs`, beside the existing cases:

```rust
#[tokio::test]
async fn split_sync_asks_for_the_symbol_it_is_given() {
    // The signature is the point: it took `&Asset` and built the URL from `asset.symbol`,
    // so a resolved asset was still fetching the label's chart. Passing the symbol makes
    // that impossible to get wrong silently.
    let (pool, user) = db_with_user("split_sync_symbol").await;
    let asset = asset(1, 1);
    let svc = offline_pricing_service();
    // No provider answer, so the count is 0; the assertion is that the call compiles and
    // returns, with the symbol argument carrying the provider spelling.
    let n = svc.sync_splits_for_asset("VWCE.DE", 1, &pool).await.unwrap();
    assert_eq!(n, 0);
}
```

- [ ] **Step 2: Run and watch it fail to compile**

Run: `cargo test --test split_sync_throttle_test split_sync_asks`
Expected: FAIL — the method takes `&Asset`.

- [ ] **Step 3: Change the signature and the URL**

In `currency_service.rs`, the signature becomes `(&self, symbol: &str, asset_id: i64, pool: &DbPool)`; the chart URL is built from `symbol` instead of `asset.symbol`; every other use of `asset.id` becomes `asset_id`. The throttle lookup keys on `asset_id`.

At `analytics.rs:270` the call becomes the resolved symbol:

```rust
        let split_symbol = provider_symbols_for(pool, &[asset.id]).await
            .remove(&asset.id)
            .unwrap_or_else(|| asset.symbol.clone());
        match currency_service.sync_splits_for_asset(&split_symbol, asset.id, pool).await {
```

*(Task 3 introduces the request-scoped map; if this task lands first, a one-element read here is correct and Task 3 replaces it. Say which in the commit.)*

- [ ] **Step 4: Run the split tests**

Run: `cargo test --test split_sync_throttle_test && cargo test --lib services::currency_service`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git commit -m "refactor(pricing): split sync takes the symbol it should fetch

It took &Asset and built the chart URL from asset.symbol, so a resolved asset still fetched the
label's chart. The signature now makes the provider spelling the caller's responsibility."
```

---

### Task 3: The three price call sites in the dated and undated report

**Spec:** §5.4's `analytics.rs` rows.

**Files:**
- Modify: `backend_rust/src/api_routes/analytics.rs:187`, `:880`/`:899` (via `resolve_close`), `:1013`

**Interfaces:**
- Consumes: `provider_symbols_for` (Task 1).
- Produces: no new interface. `build_tax_report` reads the map once, before its per-asset loop, and passes the symbol down.

- [ ] **Step 1: Write the failing tests**

In `tests/tax_report_test.rs`, one test that would fail if the call sites kept the label:

```rust
#[tokio::test]
async fn a_resolved_asset_prices_from_its_provider_symbol_and_echoes_the_label() {
    // The whole point of 1b: the close comes from the provider's spelling of the instrument,
    // while the label stays what the response names. Note what the key choice costs: the row
    // this reads and the row it caches are BOTH keyed by the provider spelling, so a resolved
    // asset stops reading the label-keyed closes cached before 1b (first report refetches),
    // and one instrument accumulates two spellings until slice 3 re-keys on asset_id.
    let (pool, user) = db_with_user("resolved_prices_by_provider_symbol").await;
    let port_id = common::seed_portfolio(&pool, user, "Resolved", "EUR").await;
    let asset = common::seed_asset(&pool, port_id, "VWCE", "Vanguard").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 100.0, 0.0, "2024-01-02T00:00:00Z").await;
    // The provider answers for the venue-spelled symbol only; the label has no price.
    // Seed BOTH spellings at different prices: with only the provider row seeded, a
    // wrong-key read is indistinguishable from an unpriceable asset (422 vs 1000). The
    // assertion below then names which key was read, not merely that something was.
    common::seed_price(&pool, "VWCE", day("2024-03-29"), "100.0").await;
    common::seed_price(&pool, "VWCE.DE", day("2024-03-29"), "120.0").await;
    sqlx::query("INSERT INTO asset_pricing_identity (asset_id, provider, provider_symbol, source)
                 VALUES ($1,'openfigi','VWCE.DE','isin+venue')")
        .bind(asset).execute(&pool).await.unwrap();

    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();
    let resp = client.get(format!(
        "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&to=2024-03-31"))
        .dispatch().await;
    assert_eq!(resp.status(), Status::Ok);
    let report: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
    assert_eq!(report["asset_totals"][0]["market_value"], "1200", "10 x 120, from VWCE.DE");
    assert_eq!(report["asset_totals"][0]["symbol"], "VWCE", "the label is still the label");
}
```

And the guard that the fallback still works, which is the case that would break every CSV-imported asset:

```rust
#[tokio::test]
async fn an_asset_with_no_resolution_still_prices_by_its_label() {
    let (pool, user) = db_with_user("unresolved_prices_by_label").await;
    let port_id = common::seed_portfolio(&pool, user, "Unresolved", "EUR").await;
    let asset = common::seed_asset(&pool, port_id, "AAA", "A").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 100.0, 0.0, "2024-01-02T00:00:00Z").await;
    common::seed_price(&pool, "AAA", day("2024-03-29"), "110.0").await;
    // No identity row: the ordinary state for a CSV-imported asset.
    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();
    let resp = client.get(format!(
        "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&to=2024-03-31"))
        .dispatch().await;
    assert_eq!(resp.status(), Status::Ok);
    let report: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
    assert_eq!(report["asset_totals"][0]["market_value"], "1100", "10 x 110, from the label");
}
```

- [ ] **Step 2: Run and watch both fail**

Run: `cargo test --test tax_report_test a_resolved_asset_prices`
Expected: FAIL — `market_value` is `"0"` (or the report 422s), because the provider symbol's row is the only one seeded.

Run: `cargo test --test tax_report_test an_asset_with_no_resolution`
Expected: PASS — this one is the regression guard, and it must keep passing after the change.

- [ ] **Step 3: Read the map once and pass the symbol down**

In `build_tax_report`, before the `for (asset, txs) in &loaded` loop:

```rust
    // One read for the whole portfolio, before the loop: this route runs on every portfolio
    // open, and a per-asset read here would be an N+1 on the hottest path in the app.
    let ids: Vec<i64> = loaded.iter().map(|(a, _)| a.id).collect();
    let provider_symbols = crate::services::identity::provider_symbols_for(pool, &ids).await;
```

Then inside the loop:

```rust
        // §5.4's fallback: a resolved symbol when there is one, the label otherwise. Absence
        // of a resolution is a cache miss, not a failure.
        let price_symbol = provider_symbols
            .get(&asset.id)
            .map(String::as_str)
            .unwrap_or(&asset.symbol);
```

and pass `price_symbol` where `&asset.symbol` is passed today, at `:985` (the `resolve_close` call), and at `:187`'s undated `get_price` in `calculate_portfolio_performance` — which needs its own one-line read, because it is a different function:

```rust
    let provider_symbols = crate::services::identity::provider_symbols_for(pool, &[asset.id]).await;
    let price_symbol = provider_symbols.get(&asset.id).map(String::as_str).unwrap_or(&asset.symbol);
```

**`resolve_close` itself does not change.** It already takes a `&str` symbol and reads `historical_prices` with `WHERE symbol = $1`, so it reads the row keyed by **whatever it was given** — the provider spelling — and on a miss `get_historical_prices` caches the fetched rows under that same string. Note the consequence in the code, because it is easy to get backwards: an asset resolved in 1a stops reading the label-keyed closes cached before 1b (its first report refetches), and one instrument accumulates two spellings until slice 3 re-keys the table on `asset_id`. Do not fix it here — a two-key read would be a third spelling to remove later.

- [ ] **Step 4: Run both tests, then the whole route suite**

Run: `cargo test --test tax_report_test && cargo test --test report_csv_test && cargo test --test fx_pricing_test`
Expected: PASS, including the two new tests and every pre-existing expectation.

- [ ] **Step 5: Commit**

```bash
git commit -m "feat(report): price from the resolved symbol, fall back to the label

One identity read per request, before the per-asset loop: this route runs on every portfolio
open. An asset with no row prices exactly as it did before, which is the state of every
CSV-imported asset until slice 2 adds an ISIN column."
```

---

### Task 4: `stats_engine` fetches by the provider symbol and keys by the label

**Spec:** §5.4's `stats_engine` row and §9's series-equality test.

**Files:**
- Modify: `backend_rust/src/engines/stats_engine.rs:132-171`
- Test: `backend_rust/tests/analytics_test.rs`

**Interfaces:**
- Consumes: `provider_symbols_for` (Task 1).
- Produces: no signature change. The maps stay keyed by `asset.symbol`; only what is fetched changes.

- [ ] **Step 1: Write the failing test — the one that catches the silent-zero failure**

```rust
#[tokio::test]
async fn a_resolved_asset_produces_the_same_series_as_one_priced_by_its_label() {
    // The failure this exists for: `symbols` (:132) is the same expression whose value is
    // passed to `get_historical_prices` (:139), and `price_map` is written with that loop
    // variable (:142) and read with `asset.symbol` (:269). Swap the fetched value without
    // keeping the write key on the label and every lookup misses — `.unwrap_or(ZERO)` turns
    // that into a silent zero, and `has_prices` still passes, so nothing warns.
    let (pool, user) = db_with_user("series_equality").await;
    let port_id = common::seed_portfolio(&pool, user, "Series", "EUR").await;

    // Two portfolios, identical except that one asset is resolved and one is not.
    let plain = common::seed_asset(&pool, port_id, "PLAIN", "Plain").await;
    common::seed_transaction_at(&pool, plain, "BUY", 10.0, 100.0, 0.0, "2024-01-02T00:00:00Z").await;
    common::seed_daily_prices(&pool, "PLAIN", "2024-01-02", "2024-03-29", "110.0").await;

    let port2 = common::seed_portfolio(&pool, user, "Series2", "EUR").await;
    let resolved = common::seed_asset(&pool, port2, "RES", "Resolved").await;
    common::seed_transaction_at(&pool, resolved, "BUY", 10.0, 100.0, 0.0, "2024-01-02T00:00:00Z").await;
    common::seed_daily_prices(&pool, "RES.DE", "2024-01-02", "2024-03-29", "110.0").await;
    sqlx::query("INSERT INTO asset_pricing_identity (asset_id, provider, provider_symbol, source)
                 VALUES ($1,'openfigi','RES.DE','isin+venue')")
        .bind(resolved).execute(&pool).await.unwrap();

    let a = performance_series(&pool, port_id, day("2024-01-02"), day("2024-03-29")).await;
    let b = performance_series(&pool, port2, day("2024-01-02"), day("2024-03-29")).await;
    assert_eq!(a.portfolio_values, b.portfolio_values, "same instrument, same series");
    assert!(a.portfolio_values.iter().all(|v| *v > Decimal::ZERO), "no silent zeros");
}
```

*(Adapt `performance_series` to whatever the file's existing helper is called — the test's point is the equality of two series and the absence of zeros.)*

- [ ] **Step 2: Run and watch it fail**

Run: `cargo test --test analytics_test a_resolved_asset_produces`
Expected: FAIL — the resolved portfolio's series is all zeros, because `RES.DE`'s rows are fetched but inserted under `RES.DE` while the lookup asks for `RES`.

- [ ] **Step 3: Fetch by the provider symbol, insert under the label**

Replace the `symbols`/`price_map` loop (`:132-171`):

```rust
    // Fetch by the resolved symbol, key by the label. The two must not collapse into one
    // variable: `price_map` is read at :269 with `asset.symbol`, and a fetch key that also
    // became the write key would make every lookup miss — silently, because the miss is
    // `.unwrap_or(Decimal::ZERO)`.
    let ids: Vec<i64> = assets.iter().map(|a| a.id).collect();
    let provider_symbols = crate::services::identity::provider_symbols_for(pool, &ids).await;

    let mut price_map: HashMap<(NaiveDate, String), Decimal> = HashMap::new();
    for asset in assets {
        let fetch_as = provider_symbols
            .get(&asset.id)
            .map(String::as_str)
            .unwrap_or(&asset.symbol);
        match currency_service.get_historical_prices(fetch_as, start_date, end_date, pool).await {
            Ok(daily_prices) => {
                for (date, price) in daily_prices {
                    price_map.insert((date, asset.symbol.clone()), price);
                }
            }
            Err(e) => {
                eprintln!("WARN: Failed to get historical prices for {}: {}", fetch_as, e);
                if let Ok(stored) = currency_service
                    .get_historical_prices_from_db(fetch_as, start_date, end_date, pool)
                    .await
                {
                    for (date, price) in stored {
                        price_map.insert((date, asset.symbol.clone()), price);
                    }
                }
            }
        }
    }
```

`symbol_isin` (`:133`) stays keyed by the label; it feeds `get_price`'s ISIN argument, not a price lookup. The reads at `:192`, `:194`, `:268-269`, `:276` are untouched — that is the point of keying the map by the label.

- [ ] **Step 4: Run the test, then the whole analytics suite**

Run: `cargo test --test analytics_test && cargo test --lib engines::stats_engine`
Expected: PASS. If any pre-existing series assertion moved, the write key is wrong — stop and look, do not update the expectation.

- [ ] **Step 5: Commit**

```bash
git commit -m "feat(stats): fetch by the resolved symbol, key the series by the label

The loop variable was both the fetch argument and the map key. Splitting them is the whole
change: the series stays label-keyed, so nothing that reads it moves, and a resolved asset
stops fetching the label's chart."
```

---

### Task 5: The gate that keeps the call sites switched

**Spec:** §9's 1b gate block.

**Files:**
- Create: `backend_rust/scripts/check_no_symbol_pricing.sh`
- Create: `backend_rust/tests/no_symbol_pricing_test.rs`
- Modify: `.github/workflows/ci.yml`, `AGENTS.md` (the eleven-gate list), `docs/auth-testing.md` §0

**Interfaces:**
- Produces: a gate that exits non-zero when a price/rate/split call is handed `asset.symbol` directly, prints what it inspected, and fails rather than skips when it inspected nothing.

- [ ] **Step 1: Write the gate**

```bash
#!/usr/bin/env bash
# Fails when a price or split-sync call is handed `asset.symbol` directly.
#
# The rule 1b establishes is not "never mention asset.symbol" — the fallback legitimately
# reads it. It is "never hand it to a call that fetches market data": the resolved symbol comes
# from `provider_symbols_for`, and the label is only the fallback that helper's caller applies.
# So this gate looks for the argument at the call, not for the field.
set -uo pipefail
cd "$(dirname "$0")/.."

CALLS='get_price|get_historical_prices|get_historical_prices_from_db|resolve_close|sync_splits_for_asset'
checked=0
failed=0

hits=$(grep -rnE "\.($CALLS)\([^)]*&asset\.symbol" src/ 2>/dev/null) || true
files=$(grep -rlE "\.($CALLS)\(" src/ 2>/dev/null | wc -l)
checked=$files

echo "files mentioning a price/rate/split call: $checked"
if [ "$checked" -eq 0 ]; then
  echo "GATE FAILED: inspected nothing — the pattern no longer matches this tree"
  exit 1
fi

if [ -n "$hits" ]; then
  echo "GATE FAILED: a call that fetches market data was handed the label:"
  echo "$hits"
  failed=1
fi

# The gate is vacuous unless the resolution helper is actually used: if every call site were
# deleted, the check above would pass trivially.
uses=$(grep -rn "provider_symbols_for(" src/ 2>/dev/null | grep -vc "^src/services/identity.rs:" || true)
echo "call sites going through the resolver: $uses"
if [ "${uses:-0}" -lt 2 ]; then
  echo "GATE FAILED: fewer than two call sites resolve through provider_symbols_for"
  failed=1
fi

[ "$failed" -eq 0 ] && echo "GATE PASSED"
exit "$failed"
```

- [ ] **Step 2: Prove it can fail**

Run: `bash scripts/check_no_symbol_pricing.sh`
Expected: `GATE PASSED`, with the two counts printed.

Then temporarily reintroduce one violation in `src/api_routes/analytics.rs` — change `price_symbol` back to `&asset.symbol` at the `get_price` call — and re-run.
Expected: `GATE FAILED`, naming the file and line. **Revert.**

Then temporarily misspell `CALLS` and re-run.
Expected: `GATE FAILED: inspected nothing`. **Revert.**

- [ ] **Step 3: Write the mutation test**

`tests/no_symbol_pricing_test.rs`, following `tests/access_gate_test.rs`'s pattern: copy the repo's `src/` into a throwaway tree, write a file containing `.get_price(&asset.symbol, None, &pool)`, run the real script against it, assert exit 1 and that the output names the file. Then a clean copy asserts exit 0.

- [ ] **Step 4: Wire it into the three registers**

- `.github/workflows/ci.yml` — add the step to `build-and-test`, beside `check_pricing_seam.sh`.
- `AGENTS.md` — add it to the numbered gate list and say whether it needs `DATABASE_URL` (it does not).
- `docs/auth-testing.md` §0 — add it in CI's order.

An unwired gate is the failure `AGENTS.md:134-137` already records.

- [ ] **Step 5: Run the gate, the mutation test, and the gate list**

Run: `bash scripts/check_no_symbol_pricing.sh && cargo test --test no_symbol_pricing_test`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git commit -m "feat(gates): fail the build when a price call is handed the label

The rule is not 'never mention asset.symbol' - the fallback reads it - but 'never hand it to a
call that fetches market data'. The gate also fails when it inspected nothing, and when fewer
than two call sites resolve through the helper, so it cannot pass vacuously."
```

---

### Task 6: Gates, artifacts, and the honest statement of what changed

**No commit; this is the gate run and the hand-over.**

- [ ] **Step 1: All eleven gates, in `AGENTS.md`'s order**

```bash
cd backend_rust
sqlx migrate run --no-dotenv
cargo sqlx prepare --check -- --all-targets
cargo test
bash scripts/check_access_gate.sh
bash scripts/check_pricing_seam.sh
bash scripts/check_backup_portability.sh
bash scripts/check_upload_path.sh
bash scripts/check_migrations.sh
bash scripts/check_sqlx_cache.sh
cargo clippy --all-targets
cargo build --release
```
Expected: all pass, plus `bash scripts/check_no_symbol_pricing.sh`.

- [ ] **Step 2: No artifact should have moved**

```bash
git diff --stat docs/openapi/openapi.json frontend/src/types/api.d.ts docs/backup-schema/v2.json
```
Expected: empty. 1b changes no route, no schema and no bundle shape.

- [ ] **Step 3: Prove the slice's boundary**

```bash
git diff --stat $(git merge-base origin/main HEAD)..HEAD -- backend_rust/migrations backend_rust/src/services/assets.rs
```
Expected: empty. 1b writes no identity and adds no migration; if either appears, the slice drifted back into 1a's work.

- [ ] **Step 4: The deploy note, in the PR body rather than the code**

1b changes what existing assets are **fetched by**. The first report after it may refetch price history under provider keys for every resolved asset — a full-book refetch against a per-IP limit the spec measures at 25/minute (§5.3). That is a deploy-event property, and it is the reason 1b ships separately from 1a with its own rollback: reverting restores label-keyed fetches, which still work because nothing was deleted.

The failure half belongs in the same note. A resolved asset's first post-deploy report abandons its label-keyed `historical_prices` cache and refetches under the provider spelling, so if the provider is unavailable at that moment the report returns **503** (`ProviderUnavailable` → `CloseFailure::Provider` → `ReportError::provider`) even though a label-keyed close was cached and would have answered before 1b. **422** is the other case and must not be used to describe an outage: the provider answered and the resolved spelling has no close — a stale or delisted resolution → `NoData` → `missing.add_price()` → 422 `no_data`. §10 states both.

---

## Self-Review

**Spec coverage.** §5.4's eleven rows → Tasks 2, 3, 4 (the FX rows are deliberately untouched: a currency pair has no ISIN, and the pair is already spelled in currency codes). §5.4's fallback rule → Tasks 1 and 3, and pinned by the "no resolution still prices by its label" test. §9's 1b block → Task 5 (gate, wiring, mutation test) and Task 4's series-equality test. §13 slice 1b → the four-task shape. §14 O9 → nothing here re-resolves, which is what "no TTL" means.

**Not in this slice, deliberately.** `currency_service`'s `cache_price` write key (a cache write is not a fetch; the split changes it), the `get_price` signature (unchanged), and the FX path (unchanged). Slice 3 owns the cache key.

**Placeholders.** None. Two instructions ask the implementer to confirm a name before editing (`performance_series`'s real name in Task 4's test; whether Task 2 lands before Task 3's request-scoped map) — both are stated as checks, not blanks.

**Review Focus coverage.** 1 → Task 3's fallback test and Task 1's empty-map test. 2 → Task 4's series-equality test, which fails on the exact mutation that would zero every series. 3 → Task 5's two failure probes and the mutation test. 4 → Task 2's signature. 5 → Task 6's boundary diff.
