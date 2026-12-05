# Closed Position Pricing Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Status: executed — shipped as #101** (merged to `main` at `0bb33d3`). The checkboxes below were
never ticked while the work was being done, so they read as outstanding when they are not; the
boxes were left as written rather than reconstructed after the fact.

**Goal:** Make a dated tax report produce a document when a position is flat at the window end, even if the provider cannot price the symbol — because the close it demands prices nothing.

**Architecture:** Two changes. In `TaxLotEngine::replay_at`, build the lots first and return early when none has quantity, so a flat position never fetches a valuation-date rate. In `build_tax_report`, when `resolve_close` returns `NoData`, ask the engine with a zero price whether anything was open: flat means emit a flat row and continue, open means the existing `missing.add_price` refusal. Provenance is nulled whenever `open_lots` is empty, so a tax file's contents do not depend on whether a provider happened to answer.

**Tech Stack:** Rust (Rocket, SQLx, rust_decimal), Postgres, React + Vite + Vitest for the copy change.

**Spec:** `docs/superpowers/specs/2026-12-01-closed-position-pricing-design.md` — read it alongside this plan; every task cites its sections.

## Global Constraints

- **Both commits must pass all eleven backend gates independently**, in the order `AGENTS.md` lists them: `sqlx migrate run --no-dotenv`, `cargo sqlx prepare --check -- --all-targets`, `cargo test`, `bash scripts/check_access_gate.sh`, `bash scripts/check_pricing_seam.sh`, `bash scripts/check_backup_portability.sh`, `bash scripts/check_upload_path.sh`, `bash scripts/check_migrations.sh`, `bash scripts/check_sqlx_cache.sh`, `cargo clippy --all-targets`, `cargo build --release`.
- **`DATABASE_URL` is required for five gates** and for `cargo test`, which creates one real database per test and panics without it. Get one from `nix-shell -p postgresql_18 --run 'bash scripts/dev-db.sh'` (run from `backend_rust/`) and export it.
- **No migration, no `sqlx::query!` added.** `.sqlx/` stays as committed; `check_migrations.sh` and `check_sqlx_cache.sh` must pass unchanged.
- **No new outbound-call seam.** Tests use `crate::offline_pricing_service()`, which 404s every symbol; `check_pricing_seam.sh` bans only `CurrencyService::new()` outside `src/main.rs`.
- **Dates are `YYYY-MM-DD` strings** in fixtures; ISO 8601 UTC everywhere. Never `toLocaleDateString`.
- **A flat asset's figures are never fabricated as zero closes.** `market_value`, `cost_basis`, `unrealized_at_end` become `0` because there is no open lot; `price_date_used`, `price_source`, `fx_rate_date_used` become JSON `null`.
- **`fx_applied` is not nulled.** A flat foreign asset reports `fx_applied: true` with `fx_rate_date_used: null`, because its realized figures really are converted.
- **Do not edit `fx_fixture`.** It is shared with `a_dated_fx_report_converts_to_base_currency_and_reports_the_rate_date_it_used`, which asserts 4 open units.

## Review Focus

1. **A position that is open at the window end but unpriceable** — must still be a `422` naming the symbol, never a silent zero. The dangerous regression is an *open* position classified flat.
2. **A window ending before a sale, for the same holding that works after it** — must still refuse (D6 item 4); the message will not say the window is the variable.
3. **A foreign-currency flat asset** — `fx_applied: true` beside `fx_rate_date_used: null`; the CSV cells must be empty, not `"0"`.
4. **An asset whose only in-scope transaction is a SPLIT or zero-quantity** — a flat row of zeros with no rows, and no refusal.
5. **A provider outage (`ProviderUnavailable`) anywhere on this path** — must remain `503` and must never be re-classified as a missing price or a missing rate.

Each of these is pinned by a test in the task that owns the code: 1 → Task 4, 2 → Task 4, 3 → Task 5, 4 → Task 4, 5 → Task 2.

---

## File Structure

| File | Responsibility | Change |
| --- | --- | --- |
| `backend_rust/src/engines/tax_engine.rs` | `replay_at` lot/mark ordering; the flat early return | Modify `:934-1005`, add a unit test to `mod tests` |
| `backend_rust/src/api_routes/analytics.rs` | The report loop: probe on `NoData`, uniformity nulling, tail unwrapping | Modify `:984-1084` |
| `backend_rust/src/schemas.rs` | `AssetTotals.price_date_used` and `fx_applied` doc comments | Modify `:427-428`, `:432` |
| `backend_rust/tests/tax_report_test.rs` | Route tests: regression, uniformity amendment, guards, FX flat, CSV | Add 5 tests, amend 1 |
| `backend_rust/tests/report_csv_test.rs` | Untouched — the CSV assertion lives beside its fixture | None |
| `frontend/src/components/ReportControls.tsx` | The 422 copy that the change falsifies | Modify `:102-104`, `:114-116` |
| `frontend/src/test/components/ReportControls.test.tsx` | Pin the amended sentence | Modify `:168-182` |
| `docs/release-notes/2026-12-01-closed-positions-need-no-price.md` | New user-facing note | Create |
| `docs/roadmap/delisted-open-position-valuation.md` | New roadmap entry (spec §11.1) | Create |
| `docs/openapi/openapi.json`, `frontend/src/types/api.d.ts` | Regenerated from the doc comments | Regenerate |

---

### Task 1: `replay_at` returns early for a flat position

**Spec:** §5.1, §11.1. **Commit 1 of 2.**

**Files:**
- Modify: `backend_rust/src/engines/tax_engine.rs:934-1005`
- Test: `backend_rust/src/engines/tax_engine.rs` (`mod tests`, after `test_replay_at_agrees_with_calculate_lots_when_both_look_at_today` around `:560`)

**Interfaces:**
- Consumes: `seed_fx(&DbPool, &str, &[(&str, &str)])` at `tax_engine.rs:45-57`; `priced_pool()` at `:41-43`; `make_tx` and `day` helpers already used by the neighbouring tests; `crate::offline_pricing_service()`.
- Produces: `TaxLotEngine::replay_at` keeps its exact signature (`:903-914`) and still returns `anyhow::Result<DatedReplay>`. For a flat position it now returns `Ok` with `open_lots: vec![]`, `current_price_base: Decimal::ZERO`, `fx_rate_date_used: None`, and `sell_breakdowns` populated. No caller signature changes.

- [ ] **Step 1: Write the failing test**

Add to `mod tests` in `tax_engine.rs`:

```rust
    #[tokio::test]
    async fn test_replay_at_needs_no_price_for_a_flat_position() {
        // A position bought and sold before the valuation date. `replay_at` spends the
        // price only on open lots' `market_value`, so the valuation-date rate is not
        // needed and must not be fetched: the newest pair row is 2024-03-01 and the
        // valuation date is 2024-03-31, which is outside `PRICE_WINDOW_FRESH_DAYS`, so an
        // implementation that still asks hits the offline mock's 404 and errors here.
        let pool = priced_pool().await;
        seed_fx(&pool, "EURUSD=X", &[
            ("2024-01-01", "1.0000"),
            ("2024-03-01", "1.1000"),
        ]).await;
        let txs = vec![
            make_tx(1, "BUY", "10.0", "100.0", "0.0", "2024-01-01T00:00:00Z"),
            make_tx(2, "SELL", "10.0", "130.0", "0.0", "2024-03-01T00:00:00Z"),
        ];
        let svc = crate::offline_pricing_service();

        let out = TaxLotEngine::replay_at(
            &txs, day("2024-03-31"), day("2024-03-31"),
            Decimal::from_str("999.0").unwrap(), "EUR", "USD", &svc, "FIFO", 30, &pool,
        )
        .await
        .expect("a flat position needs no close, so no rate lookup may fail");

        assert!(out.open_lots.is_empty(), "10 bought, 10 sold");
        assert_eq!(out.current_price_base, Decimal::ZERO);
        assert_eq!(out.fx_rate_date_used, None, "no conversion priced anything");
        assert_eq!(out.sell_breakdowns.len(), 1, "the realized leg still replays");
    }
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cd backend_rust && cargo test --lib tax_engine::tests::test_replay_at_needs_no_price_for_a_flat_position`
Expected: FAIL — an `Err` from `.expect(...)`, because `get_rate` is called for the valuation date, `rate_from_db` finds no row within `PRICE_WINDOW_FRESH_DAYS = 4` of 2024-03-31, and the offline mock answers 404 → `PricingError::NoData`.

- [ ] **Step 3: Implement the reorder and the early return**

In `replay_at`, the region currently reads: `let mut fx_rate_date_used = None;` (`:934`), the nine-line comment (`:935-943`), the `current_price_base` block (`:944-962`), then `let (buy_lots, sell_breakdowns) = Self::replay(...)` (`:964`).

Move the `Self::replay(...)` call up so it sits directly after `let mut fx_rate_date_used = None;`, keep the nine-line comment attached to the `current_price_base` block below it, and insert the early return between the replay call and that comment. The region becomes:

```rust
        let mut fx_rate_date_used = None;

        let (buy_lots, sell_breakdowns) = Self::replay(
            &sorted_txs,
            pool,
            currency_service,
            asset_currency,
            base_currency,
            strategy,
            hybrid_threshold_days,
        )
        .await?;

        // A flat position has no lot to mark: `current_price` is spent only on open lots'
        // `market_value` and `unrealized_gain_loss`, so fetching a valuation-date rate here
        // would be an outbound call that cannot change a figure. Returning early is what
        // lets the report answer for a holding whose symbol the provider has forgotten.
        if !buy_lots.iter().any(|lot| lot.qty > Decimal::ZERO) {
            return Ok(DatedReplay {
                open_lots: Vec::new(),
                sell_breakdowns,
                current_price_base: Decimal::ZERO,
                fx_rate_date_used: None,
            });
        }

        // Case-insensitive on purpose, to match `get_rate`'s own identity rule: ...
        let current_price_base = if !asset_currency.eq_ignore_ascii_case(base_currency) {
            // ... unchanged body ...
        } else {
            current_price
        };
```

- [ ] **Step 4: Fix the two stale anchors in the comment being moved past**

The comment at `:941-943` says `replay` is at `:621` and `calculate_lots` at `:778`. They are at `:639` and `:795`. Change both numbers; leave the prose.

- [ ] **Step 5: Run the test to verify it passes**

Run: `cd backend_rust && cargo test --lib tax_engine::tests::test_replay_at_needs_no_price_for_a_flat_position`
Expected: PASS.

- [ ] **Step 6: Run the whole engine suite and clippy**

Run: `cd backend_rust && cargo test --lib tax_engine && cargo clippy --all-targets`
Expected: PASS. `test_replay_at_prices_the_market_value_at_the_valuation_date` (`:496`) and `test_replay_at_agrees_with_calculate_lots_when_both_look_at_today` (`:560`) both hold an open lot, so neither reaches the early return.

- [ ] **Step 7: Add the `fx_applied` doc comment now, not in commit 2**

This commit alone creates the `fx_applied: true` / `fx_rate_date_used: null` pairing for a flat foreign asset, so the comment that makes it truthful belongs here. In `backend_rust/src/schemas.rs`, directly above `pub fx_applied: bool` (`:432`):

```rust
    /// The asset's currency differs from the portfolio base, so its realized figures are
    /// converted at their transaction-date rates. Not an assertion that a valuation-date
    /// rate was used: a flat position converts its realized legs and marks nothing, so
    /// this is `true` beside a null `fx_rate_date_used`.
```

- [ ] **Step 8: Commit**

```bash
cd backend_rust && cargo test --lib tax_engine
git add src/engines/tax_engine.rs src/schemas.rs
git commit -m "fix(pricing): replay_at needs no price for a flat position

A position flat at the valuation date has no lot for the price to mark, so
fetching a valuation-date rate was an outbound call that could not change a
figure -- and for a delisted symbol it made the whole report fail. Build the
lots first and return early when none has quantity.

Documents fx_applied, which this change makes newly non-obvious: a flat foreign
position reports fx_applied true beside a null fx_rate_date_used, because its
realized figures really are converted."
```

---

### Task 2: The report asks whether anything was open before it refuses

**Spec:** §5.2, D2, D3. **Commit 2 of 2 — part 1.**

**Files:**
- Modify: `backend_rust/src/api_routes/analytics.rs:984-1084`
- Test: `backend_rust/tests/tax_report_test.rs` (append near the other dated-report tests)

**Interfaces:**
- Consumes: `TaxLotEngine::replay_at` with its unchanged signature (Task 1) and its flat-result guarantee; `resolve_close` at `:852` returning `Result<(Decimal, NaiveDate, PriceSource), CloseFailure>`; `expired` closure bound at `:911`; `MissingItems::add_price` / `add_rate`.
- Produces: the report loop's locals become `price_date_used: Option<NaiveDate>`, `price_source: Option<PriceSource>`, `replay: DatedReplay`. Nothing outside this function observes them.

- [ ] **Step 1: Write the failing test**

Append to `backend_rust/tests/tax_report_test.rs`:

```rust
#[tokio::test]
async fn a_closed_position_needs_no_close() {
    // The live failure. GTQ1 was sold in 2022 and the provider has never heard of the
    // symbol, so the dated report refused with `missing_prices` for a position that had
    // no open lot at all. The close it demanded would not have changed a figure.
    let (pool, user) = db_with_user("a_closed_position_needs_no_close").await;
    let port_id = common::seed_portfolio(&pool, user, "Closed", "USD").await;
    let asset = common::seed_asset(&pool, port_id, "GONE", "Gone Corp").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 100.0, 0.0, "2022-01-03T00:00:00Z").await;
    common::seed_transaction_at(&pool, asset, "SELL", 10.0, 150.0, 0.0, "2022-02-04T00:00:00Z").await;
    // No price rows at all: the offline mock answers 404 for every symbol.
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&from=2022-01-01&to=2022-12-31"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok, "a flat position must not need a live price");
    let report: serde_json::Value =
        serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();

    let totals = report["asset_totals"].as_array().unwrap();
    assert_eq!(totals.len(), 1);
    assert_eq!(totals[0]["symbol"], "GONE");
    assert_eq!(totals[0]["price_source"], serde_json::Value::Null, "nothing was priced");
    assert_eq!(totals[0]["price_date_used"], serde_json::Value::Null);
    assert_eq!(totals[0]["market_value"], "0");
    assert_eq!(totals[0]["cost_basis"], "0");
    assert_ne!(totals[0]["realized_cumulative"], "0", "the realized figure must survive");

    // The rollup is what a tax file repeats, and an asset-level assertion alone would
    // pass while the totals silently dropped the figure.
    assert_ne!(report["totals"]["realized_cumulative"], "0");
    assert_ne!(report["totals"]["realized_in_window"], "0");
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cd backend_rust && cargo test --test tax_report_test a_closed_position_needs_no_close`
Expected: FAIL at `assert_eq!(resp.status(), Status::Ok)` — the response is `422` with `missing_prices: ["GONE"]`.

- [ ] **Step 3: Restructure the pricing match**

Replace `analytics.rs:984-1017` (from `let (close, price_date_used, price_source) =` through the closing `};` of the `replay_at` match) with:

```rust
        let (mut price_date_used, mut price_source, replay) =
            match resolve_close(currency_service, pool, &asset.symbol, window.to).await {
                Ok((close, date_used, source)) => {
                    let replay = match TaxLotEngine::replay_at(
                        txs, window.to, window.to, close, &asset.currency,
                        &portfolio.base_currency, currency_service, strategy, threshold_days, pool,
                    )
                    .await
                    {
                        Ok(replay) => replay,
                        Err(e) => {
                            // `replay_at` can fail three ways and they are enumerated rather
                            // than inferred: a `sqlx` error, the pricing layer's typed
                            // `ProviderUnavailable`, and `no_rate_error` — a plain
                            // `anyhow!` from that layer with no type tag, which is "this
                            // pair has no close near that date". The last is the only
                            // remaining case. Do not replace this with `?`: there is no
                            // `From<anyhow::Error> for ReportError`, and a catch-all would
                            // turn a missing rate into a whole-report 500.
                            if let Some(sq) = e.downcast_ref::<sqlx::Error>() {
                                return Err(ReportError::internal(sq.to_string()));
                            }
                            if let Some(PricingError::ProviderUnavailable(detail)) =
                                e.downcast_ref::<PricingError>()
                            {
                                return Err(ReportError::provider(detail.clone()));
                            }
                            missing.add_rate(&asset.currency, &portfolio.base_currency);
                            continue;
                        }
                    };
                    (Some(date_used), Some(source), replay)
                }
                Err(CloseFailure::NoData) => {
                    if expired() {
                        return Err(ReportError::deadline());
                    }
                    // No close, but a close may be exactly what this asset does not need.
                    // Ask the engine — the only code that defines openness — with a zero
                    // price: a flat position marks nothing, so the price is irrelevant.
                    match TaxLotEngine::replay_at(
                        txs, window.to, window.to, Decimal::ZERO, &asset.currency,
                        &portfolio.base_currency, currency_service, strategy, threshold_days, pool,
                    )
                    .await
                    {
                        Ok(probe) if !probe.open_lots.is_empty() => {
                            missing.add_price(&asset.symbol);
                            continue;
                        }
                        Ok(probe) => (None, None, probe),
                        Err(e) => {
                            // A database failure is a database failure whoever found it, so
                            // it is classified as the arm above classifies it. Anything else
                            // means the probe could not answer, and an unanswerable probe
                            // must not re-classify a missing price into a missing rate.
                            if let Some(sq) = e.downcast_ref::<sqlx::Error>() {
                                return Err(ReportError::internal(sq.to_string()));
                            }
                            eprintln!(
                                "WARN: open-lot probe failed for {}: {}",
                                asset.symbol, e
                            );
                            missing.add_price(&asset.symbol);
                            continue;
                        }
                    }
                }
                Err(CloseFailure::Provider(detail)) => return Err(ReportError::provider(detail)),
                Err(CloseFailure::Database(detail)) => return Err(ReportError::internal(detail)),
            };

        // Provenance is nulled because the position is flat, not because the close failed:
        // a close that was resolved and then priced nothing is not information a tax file
        // should carry, and leaving it would make the file depend on a warm cache.
        if replay.open_lots.is_empty() {
            price_date_used = None;
            price_source = None;
        }
```

- [ ] **Step 4: Unwrap the tail's `Some(...)` wrappers**

The locals are now `Option`, so four sites change. In `analytics.rs:1045-1062`, each `Some(price_date_used)` becomes `price_date_used` and each `Some(price_source)` becomes `price_source` — both in the two `rows.push(ReportRow::sold_lot(...))` / `unmatched(...)` calls and in the `open_lot(...)` call. In the `AssetTotals { ... }` literal at `:1070`, `price_date_used: Some(price_date_used)` becomes `price_date_used` and `price_source: Some(price_source)` becomes `price_source`. `fx_rate_date_used: replay.fx_rate_date_used` is unchanged.

- [ ] **Step 5: Run the test to verify it passes**

Run: `cd backend_rust && cargo test --test tax_report_test a_closed_position_needs_no_close`
Expected: PASS.

- [ ] **Step 6: Run the whole route suite — other tests will now fail, and that is expected**

Run: `cd backend_rust && cargo test --test tax_report_test`
Expected: FAIL in `a_window_end_on_a_non_trading_day_reports_the_close_it_used` only. Its `SOLDIT` is flat and its close *was* reachable, so D3's uniformity rule now nulls its provenance. Task 3 fixes that expectation. Any other failure is a real regression — stop and investigate.

- [ ] **Step 7: Commit**

```bash
git add src/api_routes/analytics.rs tests/tax_report_test.rs
git commit -m "fix(report): ask whether anything was open before refusing on a missing price

When resolve_close answers NoData the report now probes the engine with a zero
price. A flat position produces a document instead of a 422; an open one keeps
today's missing_prices refusal. An inconclusive probe preserves today's payload
rather than re-classifying a missing price as a missing rate, and a sqlx error
is still a 500 whoever found it.

Provenance is nulled whenever no lot is open, on both the Ok and the probe path,
so a tax file's contents do not depend on whether a provider happened to answer."
```

---

### Task 3: Amend the non-trading-day test for uniform provenance

**Spec:** §7 "The uniformity case", D3. **Part of commit 2.**

**Files:**
- Modify: `backend_rust/tests/tax_report_test.rs:479-485`

**Interfaces:**
- Consumes: `fixture(&pool, user, "2024-06-28")` at `:262`, which seeds a flat `SOLDIT` (60 + 40 bought, 100 + 10 sold) and an open `HELDIT` (50 bought), with daily prices through the given date.
- Produces: nothing other tasks consume.

- [ ] **Step 1: Replace the two blanket loops**

Replace `tax_report_test.rs:479-485` (the `for totals in ...` and `for row in ...` loops) with:

```rust
    let totals = report["asset_totals"].as_array().unwrap();
    let sold = totals.iter().find(|t| t["symbol"] == "SOLDIT").expect("SOLDIT");
    let held = totals.iter().find(|t| t["symbol"] == "HELDIT").expect("HELDIT");

    // SOLDIT is flat at the window end — 100 bought, 100 + 10 sold — so the close it
    // resolved priced nothing. Reporting it would make this file's contents depend on
    // whether the provider happened to answer.
    assert_eq!(sold["price_date_used"], serde_json::Value::Null);
    assert_eq!(sold["price_source"], serde_json::Value::Null);
    assert_eq!(sold["market_value"], "0");
    assert_eq!(sold["unrealized_at_end"], "0");
    assert_ne!(sold["realized_cumulative"], "0", "the realized figure still travels");

    // HELDIT is open, so the close it used is still the answer this test exists for.
    assert_eq!(held["price_date_used"], "2024-06-28");
    assert_eq!(held["price_source"], "database");

    for row in report["rows"].as_array().unwrap() {
        let expected = if row["symbol"] == "SOLDIT" {
            serde_json::Value::Null
        } else {
            serde_json::json!("2024-06-28")
        };
        assert_eq!(row["price_date_used"], expected, "{}", row["symbol"]);
    }
```

- [ ] **Step 2: Update the test's comment to say what it now pins**

Replace the three-line comment at `:460-462` with:

```rust
    // 2024-06-30 is a Sunday and the fixture stops on the Friday before it (2 days, inside
    // `PRICE_WINDOW_FRESH_DAYS = 4`), so the database answers. The open asset must state
    // which close priced it — silent substitution is the failure Goal 5 names — while the
    // flat asset states none, because its close priced nothing.
```

- [ ] **Step 3: Run it**

Run: `cd backend_rust && cargo test --test tax_report_test a_window_end_on_a_non_trading_day`
Expected: PASS.

- [ ] **Step 4: Run the rest of the route suite**

Run: `cd backend_rust && cargo test --test tax_report_test && cargo test --test report_csv_test && cargo test --test fx_pricing_test`
Expected: PASS on all three. `report_csv_test.rs:453` (`QUIET`, fully sold) asserts only `realized_cumulative != 0`; `fx_pricing_test.rs` drives `calculate_lots`, which this plan does not touch.

- [ ] **Step 5: Commit with Task 4** (one commit covers the route tests; do not commit mid-task if Task 4 follows immediately in the same working session).

---

### Task 4: Pin the three guards

**Spec:** §7 "invariant guard", "partial-sell guard", "SPLIT-only case"; D6 items 4 and 6. **Part of commit 2.**

**Files:**
- Test: `backend_rust/tests/tax_report_test.rs` (append)

**Interfaces:**
- Consumes: `seed_portfolio`, `seed_asset`, `seed_asset_currency`, `seed_transaction_at`, `seed_price`, `db_with_user`, `build_rocket`, `Client`.
- Produces: nothing other tasks consume.

- [ ] **Step 1: Write the partial-sell guard (D6 item 4 — the spec's most user-visible caveat)**

```rust
#[tokio::test]
async fn a_window_ending_before_the_sale_still_refuses() {
    // D6 item 4. The same holding that now produces a report for a window ending after
    // the sale still refuses one ending before it, because there the position is open and
    // genuinely needs a mark. The existing guard is buy-only, so it cannot see a flatness
    // rule that treats "has sold at least once" as flat; this one can.
    let (pool, user) = db_with_user("a_window_ending_before_the_sale_still_refuses").await;
    let port_id = common::seed_portfolio(&pool, user, "Half Sold", "USD").await;
    let asset = common::seed_asset(&pool, port_id, "GONE", "Gone Corp").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 100.0, 0.0, "2022-01-03T00:00:00Z").await;
    common::seed_transaction_at(&pool, asset, "SELL", 4.0, 150.0, 0.0, "2022-02-04T00:00:00Z").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&from=2022-01-01&to=2022-02-03"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::UnprocessableEntity, "6 units are still open on 2022-02-03");
    let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
    assert_eq!(body["missing_prices"], serde_json::json!(["GONE"]));
    assert_eq!(body["retryable"], false);
}
```

- [ ] **Step 2: Write the SPLIT-only case (D6 item 6)**

```rust
#[tokio::test]
async fn a_split_only_asset_is_flat_and_needs_no_close() {
    // D6 item 6. A SPLIT creates no lot and consumes none, so nothing is open and no close
    // is needed. No prices are seeded: with a reachable close today's code already emits
    // this shape, so a seeded fixture would pass before the change and prove nothing.
    let (pool, user) = db_with_user("a_split_only_asset_is_flat_and_needs_no_close").await;
    let port_id = common::seed_portfolio(&pool, user, "Split Only", "USD").await;
    let asset = common::seed_asset(&pool, port_id, "SPLTT", "Split Only Corp").await;
    common::seed_transaction_at(&pool, asset, "SPLIT", 2.0, 1.0, 0.0, "2024-03-01T00:00:00Z").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&to=2024-06-30"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let report: serde_json::Value =
        serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();

    let totals = report["asset_totals"].as_array().unwrap();
    assert_eq!(totals.len(), 1);
    assert_eq!(totals[0]["symbol"], "SPLTT");
    assert_eq!(totals[0]["market_value"], "0");
    assert_eq!(totals[0]["price_source"], serde_json::Value::Null);
    assert!(report["rows"].as_array().unwrap().is_empty(), "nothing was sold and nothing is open");
}
```

- [ ] **Step 3: Write the inconclusive-probe guard**

```rust
#[tokio::test]
async fn an_unreachable_rate_does_not_turn_a_missing_price_into_a_missing_rate() {
    // D2's rule, stated as a guard: this payload is today's, and it must stay today's. The
    // seeding has two halves and both are required. The pair row near `to` satisfies the
    // route's prefetch (`stored_window_is_fresh` against the window end). No pair row near
    // the transaction date makes the probe's own `get_rate` miss the database and take the
    // offline mock's 404, which is what forces the probe to fail at all — with a fresh row
    // at the transaction date the probe would succeed and the ordinary open-asset branch
    // would answer instead, leaving this arm untested.
    let (pool, user) = db_with_user("an_unreachable_rate_does_not_turn_a_missing_price_into_a_missing_rate").await;
    let port_id = common::seed_portfolio(&pool, user, "Probe", "EUR").await;
    let asset = common::seed_asset_currency(&pool, port_id, "PROBE", "Probe Corp", "USD").await;
    common::seed_transaction_at(&pool, asset, "BUY", 10.0, 100.0, 0.0, "2024-01-02T00:00:00Z").await;
    common::seed_price(&pool, "USDEUR=X", day("2024-06-28"), "0.9000").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&to=2024-06-30"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::UnprocessableEntity);
    let body: serde_json::Value = serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();
    assert_eq!(body["missing_prices"], serde_json::json!(["PROBE"]), "the symbol, not the pair");
    assert_eq!(body["missing_rates"], serde_json::json!([]), "a missing price must not become a missing rate");
}
```

- [ ] **Step 4: Run all three and confirm the guards hold**

Run: `cd backend_rust && cargo test --test tax_report_test a_window_ending_before_the_sale_still_refuses an_unreachable_rate_does_not_turn_a_missing_price_into_a_missing_rate`
Run: `cd backend_rust && cargo test --test tax_report_test a_split_only_asset_is_flat_and_needs_no_close`
Expected: PASS. The first two pass before and after this change — they are guards against a mis-write, not red-green tests. The third passes after Task 2 only.

- [ ] **Step 5: Verify the guard has teeth**

Temporarily change the probe's inconclusive arm to `missing.add_rate(&asset.currency, &portfolio.base_currency); continue;` and re-run the second test.
Expected: FAIL with `missing_rates: [{"from":"USD","to":"EUR"}]` — proving the assertion distinguishes the two payloads. **Revert the change.**

- [ ] **Step 6: Commit**

```bash
git add tests/tax_report_test.rs
git commit -m "test(report): pin the flat-position guards

Covers the three shapes the fix must not over-reach: a window ending before the
sale (still a 422 naming the symbol), a SPLIT-only asset (a flat row of zeros,
no refusal), and a probe that cannot answer (today's missing_prices payload, not
a re-classified missing rate). The last one's fixture seeds the pair near the
window end and not near the transaction date; either half alone leaves the arm
untested."
```

---

### Task 5: The foreign flat asset and its CSV cells

**Spec:** §7 "The FX case" and "The CSV assertion"; D3, D6 item 2. **Part of commit 2.**

**Files:**
- Test: `backend_rust/tests/tax_report_test.rs` (append)

**Interfaces:**
- Consumes: `fx_fixture(&pool, user) -> (i64, i64)` at `:547` — **called, never edited**; `common::seed_transaction_at`; the CSV response via `&format=csv`.
- Produces: nothing other tasks consume.

- [ ] **Step 1: Write the test, selling the remaining units on the existing sell date**

```rust
#[tokio::test]
async fn a_flat_foreign_asset_reports_no_provenance_and_converts_nothing_at_the_end() {
    // D3 applied across currencies: the close is reachable here (AAPL is seeded at
    // 2024-03-29, inside the window), so this asset arrives on the Ok path and its close
    // is discarded as well -- which is the point. A same-currency fixture would not show
    // it, because `fx_rate_date_used` is already null there.
    //
    // `fx_fixture` is shared with the open-position FX test and is NOT edited: it leaves 4
    // units open, and that test asserts market_value 468.0, cost_basis 348.0 and an
    // OPEN_LOT row of 4. The remaining 4 are sold here, on the fixture's own sell date --
    // a new date would fall outside `PRICE_WINDOW_FRESH_DAYS = 4` of the seeded pair rows
    // and turn this into a `missing_rates` failure.
    let (pool, user) = db_with_user("a_flat_foreign_asset_reports_no_provenance").await;
    let (port_id, asset) = fx_fixture(&pool, user).await;
    common::seed_transaction_at(&pool, asset, "SELL", 4.0, 130.0, 0.0, "2024-03-08T00:00:00Z").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?strategy=FIFO&threshold_days=30&from=2024-01-01&to=2024-03-31"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let report: serde_json::Value =
        serde_json::from_str(&resp.into_string().await.unwrap()).unwrap();

    let totals = &report["asset_totals"][0];
    assert_eq!(totals["fx_applied"], true, "the realized figures really are converted");
    assert_eq!(totals["fx_rate_date_used"], serde_json::Value::Null, "but nothing was marked");
    assert_eq!(totals["price_date_used"], serde_json::Value::Null);
    assert_eq!(totals["price_source"], serde_json::Value::Null);
    assert_eq!(totals["market_value"], "0");
    assert_eq!(totals["cost_basis"], "0");
    assert_ne!(totals["realized_cumulative"], "0");
}
```

- [ ] **Step 2: Run it**

Run: `cd backend_rust && cargo test --test tax_report_test a_flat_foreign_asset_reports_no_provenance`
Expected: PASS.

- [ ] **Step 3: Add the CSV assertion in the same binary**

The CSV parsing helpers live in `report_csv_test.rs` and are private to that binary, while `fx_fixture` is private to `tax_report_test.rs` — so the CSV check goes here, next to its fixture. Append:

```rust
/// The CSV as `(header, rows)`. No fixture here contains a comma inside a cell.
fn parse_csv(body: &str) -> (Vec<&str>, Vec<Vec<&str>>) {
    let body = body.strip_prefix('\u{FEFF}').unwrap_or(body);
    let lines: Vec<&str> = body.trim_end_matches("\r\n").split("\r\n").collect();
    let header: Vec<&str> = lines[0].split(',').collect();
    let rows = lines[1..].iter().map(|l| l.split(',').collect()).collect();
    (header, rows)
}

fn csv_cell<'a>(header: &[&str], row: &'a [&'a str], column: &str) -> &'a str {
    let i = header.iter().position(|c| *c == column).unwrap_or_else(|| panic!("no {column} column"));
    row[i]
}

#[tokio::test]
async fn a_flat_foreign_assets_csv_cells_are_empty_not_zero() {
    // A zero in these cells would be a fabricated close. The three provenance cells must be
    // empty on every row the flat foreign asset emits.
    let (pool, user) = db_with_user("a_flat_foreign_assets_csv_cells_are_empty_not_zero").await;
    let (port_id, asset) = fx_fixture(&pool, user).await;
    common::seed_transaction_at(&pool, asset, "SELL", 4.0, 130.0, 0.0, "2024-03-08T00:00:00Z").await;
    let client = Client::tracked(build_rocket(pool, user)).await.unwrap();

    let resp = client
        .get(format!(
            "/api/portfolios/{port_id}/tax-summary?from=2024-01-01&to=2024-03-31&format=csv"
        ))
        .dispatch()
        .await;
    assert_eq!(resp.status(), Status::Ok);
    let (header, rows) = parse_csv(&resp.into_string().await.unwrap());

    assert!(!rows.is_empty(), "the sell legs still emit rows");
    for row in &rows {
        assert_eq!(csv_cell(&header, row, "price_date_used"), "");
        assert_eq!(csv_cell(&header, row, "price_source"), "");
        assert_eq!(csv_cell(&header, row, "fx_rate_date_used"), "");
    }
}
```

- [ ] **Step 4: Run it**

Run: `cd backend_rust && cargo test --test tax_report_test a_flat_foreign_assets_csv_cells_are_empty`
Expected: PASS.

- [ ] **Step 5: Verify it fails without the fix**

Comment out the uniformity block (`if replay.open_lots.is_empty() { ... }`) in `analytics.rs` and re-run.
Expected: FAIL — `price_date_used` is `"2024-03-29"`, not `""`. **Restore the block.**

- [ ] **Step 6: Run the FX tests together, including the open-position one**

Run: `cd backend_rust && cargo test --test tax_report_test fx`
Expected: PASS, including `a_dated_fx_report_converts_to_base_currency_and_reports_the_rate_date_it_used` — proof `fx_fixture` was not modified.

---

### Task 6: The copy the change falsifies, and the regenerated artifacts

**Spec:** §5.3, D6 item 3. **Part of commit 2.**

**Files:**
- Modify: `frontend/src/components/ReportControls.tsx:102-104`, `:114-116`
- Modify: `frontend/src/test/components/ReportControls.test.tsx:168-182`
- Modify: `backend_rust/src/schemas.rs:427-428` (`AssetTotals.price_date_used`)
- Regenerate: `docs/openapi/openapi.json`, `frontend/src/types/api.d.ts`
- Modify: `backend_rust/tests/tax_report_test.rs:580-582`, `:642-644` (comments only)

**Interfaces:**
- Produces: no code interface. The wire description of `price_date_used` widens, which is why both generated artifacts regenerate.

- [ ] **Step 1: Amend the user-visible sentence**

`ReportControls.tsx:114-116` currently reads:

```tsx
                There is no price or rate for what is listed above on or before the window&apos;s
                end. Changing the dates or the strategy will not produce it.
```

Change the second line to (note the single space where `"the dates or"` was):

```tsx
                end. Changing the strategy will not produce it.
```

- [ ] **Step 2: Amend the developer comment above it**

`ReportControls.tsx:102-104` states the same falsified claim. Replace it with:

```tsx
          {/* Two different 422s land here and only one of them is the window's fault.
              When the server named missing symbols or pairs, the window cannot help: the
              price or rate simply is not there. Widening the window past a sale can,
              because the position is then flat and needs no close at all. */}
```

- [ ] **Step 3: Amend the test rather than adding a parallel one**

In `ReportControls.test.tsx`, replace the `it(...)` block at `:168-182` with:

```tsx
  it('does not blame the dates when the server named what is missing', () => {
    // Two different 422s reach the same panel. When the response listed missing symbols or
    // pairs, the window cannot help -- the price or rate is not there -- and telling the
    // user otherwise sends them fiddling with a control that is not even on this tab.
    // Widening the window past a sale is the exception, and the copy no longer denies it.
    renderControls({
      error: {
        error: 'no price or rate exists at or before the requested date',
        missing_prices: ['ZZZZ'], missing_rates: [],
        missing_prices_total: 1, missing_rates_total: 0, retryable: false,
      },
    })
    expect(screen.getByText(/no price or rate for what is listed/i)).toBeInTheDocument()
    expect(screen.getByText(/changing the strategy will not produce it/i)).toBeInTheDocument()
    expect(screen.queryByText(/changing the dates or the strategy/i)).toBeNull()
    expect(screen.queryByText(/the dates or the strategy have to change/i)).toBeNull()
  })
```

- [ ] **Step 4: Run the frontend tests**

Run: `cd frontend && npm test -- ReportControls`
Expected: PASS, including `does blame the window when nothing was listed` (`:184`), which asserts the *other* branch's sentence and is untouched.

- [ ] **Step 5: Widen the `price_date_used` doc comment**

In `backend_rust/src/schemas.rs:427-428`, replace:

```rust
    /// The close that priced this asset, and the date it actually came from. Null when
    /// the asset has no transaction at or before the window end, so no close was needed.
```

with:

```rust
    /// The close that priced this asset, and the date it actually came from. Null when no
    /// close was needed — either the asset has no transaction at or before the window end,
    /// or it has no open position there.
```

- [ ] **Step 6: Amend the two comments that assert the now-relaxed invariant**

`tests/tax_report_test.rs:580-582` says `fx_applied` true beside a non-null `fx_rate_date_used` is "the cell that lies". Append one sentence so a later reader does not restore it:

```rust
    //    A provenance cell that says a conversion happened and then names no rate date
    //    is the cell that lies. A *flat* position is the one exception: it converts its
    //    realized legs and marks nothing, so `fx_applied` is true beside a null rate date
    //    and `fx_applied` refers to the realized conversion, not to a mark.
```

Apply the same one-sentence qualifier to the mirror comment at `:642-644`.

- [ ] **Step 7: Regenerate both artifacts**

```bash
cd backend_rust && cargo run --bin backend_rust -- --print-openapi > ../docs/openapi/openapi.json
cd ../frontend && npm run generate-types
```

- [ ] **Step 8: Verify the regenerated diff is only the two comments**

Run: `git diff --stat docs/openapi/openapi.json frontend/src/types/api.d.ts && git diff -U0 docs/openapi/openapi.json | grep '^[+-]' | grep -v '^[+-][+-]'`
Expected: the changed lines are the `price_date_used` description and the new `fx_applied` description; nothing else.

- [ ] **Step 9: Run lint and the full frontend suite**

Run: `cd frontend && npm run lint && npm test`
Expected: PASS.

- [ ] **Step 10: Commit**

```bash
git add frontend/src/components/ReportControls.tsx frontend/src/test/components/ReportControls.test.tsx \
        backend_rust/src/schemas.rs backend_rust/tests/tax_report_test.rs \
        docs/openapi/openapi.json frontend/src/types/api.d.ts
git commit -m "docs(api): a closed position needs no close, and the copy can say so

The 422 panel told users that changing the dates would not produce the report.
After this change, moving the window past a sale does, so the sentence drops
'the dates or'. The developer comment above it and the test that pins the copy
are amended with it rather than duplicated.

AssetTotals.price_date_used now means 'no close was needed' for two reasons, and
fx_applied is documented because a flat foreign position reports it true beside a
null rate date. Both artifacts regenerated."
```

---

### Task 7: Release note, roadmap entry and the supersede markers

**Spec:** §5.3, D6. **Part of commit 2.**

**Files:**
- Create: `docs/release-notes/2026-12-01-closed-positions-need-no-price.md`
- Create: `docs/roadmap/delisted-open-position-valuation.md`
- Modify: `docs/release-notes/2026-11-30-provider-404-is-no-data.md`, `docs/release-notes/2026-11-09-tax-report.md`, `docs/roadmap/pricing-identity.md`

**Interfaces:**
- Produces: no code interface.

- [ ] **Step 1: Write the release note**

Create the file with this body (release notes describe user-visible change):

```markdown
# A closed position no longer needs a live price

Branch `fix/closed-position-pricing`.

## What a user will notice

**A report about a holding you have sold produces again.** `GET
/api/portfolios/<id>/tax-summary` refused with `422`, `missing_prices: ["GTQ1"]`, for a
position sold years before the window. It demanded a market price for a position that had
no open lot, and that price would not have changed a figure: realized P&L never uses it.

**A closed position reports no pricing provenance.** Its `price_date_used`,
`price_source` and `fx_rate_date_used` are `null` in the JSON and empty in the CSV, because
nothing was priced. Its `market_value`, `cost_basis` and `unrealized_at_end` are `0` —
there is no open lot to mark. `fx_applied` stays `true` for a foreign holding, because its
realized figures really are converted, at their transaction-date rates.

**What still refuses, and why it can look flaky:**

- A window ending *before* the sale. There the position is open and genuinely needs a mark,
  so the same holding produces a report for a later window and a `422` for an earlier one.
  The message does not say the window is the variable.
- A foreign holding whose currency pair is not fresh at the window end. That refusal is
  older than this change and also affects open positions.

## What did not change

No migration, no configuration, no change to the undated route or to the performance
series. `AssetTotals` — the `asset_totals` array — gains no field; three existing fields
become nullable in a state where they previously carried a value that priced nothing.
```

- [ ] **Step 2: Write the roadmap entry for the deferred defect**

Create `docs/roadmap/delisted-open-position-valuation.md`:

```markdown
# A delisted position still open is valued at zero

Status: **proposed, not started.** Recorded 2026-12-01, while writing
`docs/superpowers/specs/2026-12-01-closed-position-pricing-design.md`.

## The defect

`stats_engine.rs:191-208` back-fills every date in the window with a spot price, in a loop
that runs before the per-date series loop at `:245`. When `get_price` fails it yields
`Decimal::ZERO` and the fallback inserts nothing, so a position that is **open** and whose
symbol no longer resolves is valued at zero on every day of the performance series. That
moves `portfolio_values`, `daily_returns` and `twr` — a wrong number rather than a refusal.

## Why it is not the closed-position bug

The fix for a *closed* position (`2026-12-01-closed-position-pricing-design.md`) returns
early when nothing is open, which cannot be applied here: a position bought before the
window and sold inside it was open on every day up to the sale, so "open at the window end"
is the wrong predicate and skipping the fill would value those days at zero.

## What it needs

A per-date question rather than a per-window one, and a test asserting the series is
unchanged for an asset whose price resolves on every date but one. It cannot be done by
reusing the closed-position fix.
```

- [ ] **Step 3: Add the three supersede markers**

Place the marker directly after the H1, with a blank line below it. Where a blockquote or status line already follows the title — `2026-11-09-tax-report.md:3-6` and `docs/roadmap/pricing-identity.md:3` — the new marker goes **above** the existing one.

Release notes:

```markdown
> **Superseded 2026-12-01:** the behaviour described here changed in
> `docs/release-notes/2026-12-01-closed-positions-need-no-price.md`.
```

Roadmap (`pricing-identity.md`) gets the spec-shaped variant:

```markdown
> **Superseded 2026-12-01:** the diagnosis here is superseded by
> `docs/superpowers/specs/2026-12-01-closed-position-pricing-design.md`.
```

Apply the first to `2026-11-30-provider-404-is-no-data.md` and `2026-11-09-tax-report.md`; the second to `docs/roadmap/pricing-identity.md`.

- [ ] **Step 4: Verify the markers and the new files**

Run: `git status --short docs/ && head -5 docs/release-notes/2026-11-09-tax-report.md docs/roadmap/pricing-identity.md`
Expected: three modified, two new; each marker appears above any pre-existing one; no body text of a shipped note was altered.

- [ ] **Step 5: Commit**

```bash
git add docs/release-notes docs/roadmap
git commit -m "docs: release note and roadmap entry for closed-position pricing

The note states the six user-visible changes, including the two that still
refuse, so the fix does not read as flaky. Three shipped documents get supersede
markers rather than rewritten bodies: two release notes whose advice is now
obsolete for closed positions, and the identity roadmap that framed this refusal
as an identity problem.

The roadmap entry records the larger defect this work found and did not fix:
stats_engine silently values a delisted-but-open position at zero, moving twr."
```

---

### Task 8: Full gates, then the live confirmation

**Spec:** §10, §9. **No commit; this is the gate run and the hand-over.**

**Files:** none modified.

- [ ] **Step 1: Bring up the database**

```bash
cd backend_rust && nix-shell -p postgresql_18 --run 'bash scripts/dev-db.sh'
```
Export the `DATABASE_URL` it prints.

- [ ] **Step 2: Run all eleven gates from `backend_rust/`**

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
Expected: all pass. `check_migrations.sh` inspects the database, so it means something only because the migrate step above ran on an untouched one.

- [ ] **Step 3: Run the frontend gates**

```bash
cd frontend && npm run lint && npm test
```
Expected: PASS.

- [ ] **Step 4: Confirm the two commits pass independently**

```bash
git log --oneline -4
git stash list
# Check out commit 1 alone and run the backend gates, then return.
git checkout <commit-1-sha> && cd backend_rust && cargo test && cd ..
git checkout -
```
Expected: commit 1 passes on its own. If it does not, squash it into commit 2 rather than shipping a broken intermediate commit.

- [ ] **Step 5: Hand over the live confirmation (do not claim G1 is met without it)**

After deploy, re-run the report that motivated the change against the live portfolio on titan — the window containing the `GTQ1` position — and attach the produced CSV to the merge record. **There is no pre-change document to diff it against: that window answers 422 today.** Check instead: `GTQ1`'s realized rows equal the undated route's `realized_pnl` for that asset, its `market_value`, `cost_basis` and `unrealized_at_end` are `0`, and every other asset's figures are unchanged against a pre-change report of a window that did succeed.

---

## Self-Review

**Spec coverage.** §5.1 → Task 1. §5.2 → Tasks 2–4. §5.3 → Tasks 6–7. §6 → asserted in Tasks 2, 3, 5. §7 → Tasks 1–5 (regression, uniformity, inconclusive guard, FX, CSV, invariant guard, partial-sell guard, SPLIT case, `replay_at` unit test). §8 → no task, no code. §9 → Task 8 step 4. §10 → Task 8. §11.1 → Task 7 step 2.

**Placeholders.** None: every step carries the code, command or text it needs.

**Type consistency.** `replay_at`'s signature is unchanged throughout; the route's locals are `Option<NaiveDate>` / `Option<PriceSource>` in Tasks 2, 3 and 5; `market_value` is asserted as the string `"0"` because `decimal_json` serializes with `serialize_str` (`db_types.rs:31`).

**Review Focus coverage.** 1 (open-unpriceable still 422) → Task 4 partial-sell guard + the existing buy-only guard. 2 (window before sale) → Task 4. 3 (foreign flat) → Task 5. 4 (SPLIT/zero-quantity) → Task 4. 5 (provider outage stays 503) → Task 2 preserves both `Err(CloseFailure::Provider)` arms and the `ProviderUnavailable` downcast; `a_provider_outage_is_still_a_503_and_names_no_symbol` must keep passing in Task 3 step 4.
