# A closed position must not need a live price

- **Date:** 2026-12-01
- **Status:** Spec under Goldfish review, round 1 repairs applied. Not approved for
  implementation; §8 carries the residual risks and §4 records what was rejected and why.
- **Symptom:** a dated tax report refuses to produce, listing `No price for GTQ1`
  (`frontend/src/components/ReportControls.tsx:91`), for a holding sold years before the
  report window and with no open position in it.
- **Related:** `2026-12-01-pricing-identity-design.md` §15 traced this from that document's
  motivating example. This spec fixes it; that spec is separate work and is **not** a
  prerequisite — nothing here depends on ISIN resolution, a venue, a provider symbol, or a
  schema change.
- **Implementation plan:** not yet written.
- **Review record:** `goldfish_review_report_closed-position.md` (repo root).

Claims marked *measured* were run 2026-12-01 against the code at `a4af2e1` or the live row.
Everything else in this document is a reading of the code at that commit, with the line
cited.

## 1. Problem statement

A tax report is a document the user needs and cannot get. The report refuses because it
demands a market price for a position that has been closed for years, and **the price it
demands would not have changed a single figure on the report.** The defect is an ordering
error at one call site: the report asks a provider for a close, and only afterwards
discovers it had no open lot to spend it on.

## 2. The failure, step by step

The live case *measured*: one asset, bought and **sold on 2022-02-04**, on a listing Yahoo no
longer knows (the issuer was delisted in 2023 — `GTQ1`, ISIN `ES0143416115`). Asset currency
`EUR`, portfolio base currency `EUR`, both read from the live row.

1. The buys and sells are in `transactions`. The asset row never goes away: position is
   derived from transactions and `assets` has no closed or active flag
   (`0001_init.sql:49-58`).
2. The dated report iterates every asset with **any** transaction at or before the window
   end — `in_scope`, `analytics.rs:951`. A position closed years ago satisfies that.
3. It then demands a close at or before the window end: `analytics.rs:985`, `resolve_close`
   at `:852`. The database read is a **narrow** window — `window_start` is computed at
   `:858` and used at `:866` and `:872` — so cached history from the years the security was
   live does not satisfy it. The provider is asked. The provider has never heard of the
   symbol.
4. `CloseFailure::NoData` → `missing.add_price(&asset.symbol)` (`:988`) → the report is
   refused and the UI prints `No price for GTQ1`.
5. **The close is never used.** `replay_at` spends `current_price` on exactly two things —
   `market_value` and `unrealized_gain_loss` — and only for lots with `qty > Decimal::ZERO`
   (`tax_engine.rs:975-999`). `replay()`, which produces realized P&L, takes no price
   parameter at all (`tax_engine.rs:639-647`). A flat position has no open lot, so the
   missing close could not have changed anything.

The undated paths carry the same ordering defect with a harder failure. `calculate_lots`
converts the supplied price at `Utc::now()`'s rate (`tax_engine.rs:809-824`) **before** it
calls `replay()` (`:826`), and unlike `replay_at` it has no early return for an empty
transaction set. A rate failure there propagates and `undated_summary` maps any engine error
to `ReportError::internal` (`analytics.rs:205-209`) — a whole-portfolio **500**, not a WARN.
So "the undated path is softer" is true of the price leg and false of the rate leg.

## 3. Goals and non-goals

**Goals.**

- A report window in which a position is closed produces a document, with its realized
  figures, whether or not any price or rate for that asset is reachable.
- The engine is the only thing in the codebase that decides whether a position is open.
- A closed position reports no pricing provenance rather than a fabricated one.

**Non-goals.**

- Delisted-security handling for positions that are genuinely **open** — a manual final
  value, a "delisted" state, closing a position without a sell. A real gap, a separate
  product decision, and not this bug: this position was sold.
- Asset identity, ISIN resolution, venues, provider symbols. Separate spec.
- The two divergent currency suffix tables. Not implicated: the live row is `EUR` in a `EUR`
  portfolio, so `fx_applied` is false (`analytics.rs:944`) and no rate is fetched for this
  asset at all. That is corroborating evidence — it is why the failure named `missing_prices`
  and not `missing_rates`.
- `stats_engine`'s daily series. See D4.
- Any schema change. See D5.

## 4. Decisions

Each decision names what it rejects, because the rejected option is the one the next reader
will reach for.

### D1 — The engine decides openness; nothing else does

`replay_at` already returns `open_lots`, already filtered on `qty > Decimal::ZERO`
(`tax_engine.rs:975-999`). The report computes "is anything open" *after* it has asked the
provider, when the answer it wants is the very next thing it produces. So the fix is an
ordering change, and the openness question is answered by the only code that defines it.

*Rejected: a scalar running-total predicate (BUY adds, SELL subtracts, SPLIT multiplies).*
Round 1 of this document specified exactly that and four reviewers broke it three different
ways. It has no lot-eligibility rule, so a sell dated before its buy leaves the engine
holding an open lot while the total nets to zero — and that is an existing fixture,
`test_sell_breakdown_before_any_buy_is_all_unmatched` (`tax_engine.rs:327-338`). It has no
floor, so an over-sell leaves a permanent negative offset that silently cancels a later
purchase. Both failures go the wrong way: an open position marked at zero, with no error.
`tax_report_test.rs`'s shared fixture over-sells by 10 units (`:247`), so the pathological
shape is already in the test data.

*Rejected: a predicate derived from the engine's own eligibility loop.* Correct, and the
runner-up. Rejected only because it is a new function whose equivalence must be proven and
pinned forever, where reordering costs no new code at all. If the two-pass cost of D2 ever
proves unacceptable, this is the fallback, and it must then **consolidate**
`stats_engine.rs:216-262` onto the same function rather than sit beside it — that code is
already a scalar running total with split ratios and a floor at `:255`, and a third model
with a different floor convention is worse than either.

**Implements:** §5.1, §5.2.

### D2 — Two passes, not a predicted price

At the report call site, run `replay_at` once with a zero price **before** anything is asked
of a provider. If `open_lots` is empty, emit the flat row and continue. Otherwise fetch the
FX pair and the close and run `replay_at` again with the real price.

The cost, stated rather than assumed: for a **flat** asset nothing is added — the first pass
is the only pass, and §5.1 makes it spend no rate on a mark. For an **open** asset
`replay()` runs twice. Its only outbound work is one `get_rate` per transaction
(`tax_engine.rs:651-657`), and `get_rate`'s fallback fetches and persists a whole
`FX_SERIES_WINDOW_DAYS` window and caches it in memory (`currency_service.rs:517-553`), so
the second pass answers from cache and the pair costs at most one extra window fetch — not
one per transaction. For a same-currency asset `replay()` spends no rate at all
(`:652`, rate `ONE`), so the second pass is pure in-memory arithmetic.

*Rejected: one pass, with the openness question predicted in advance.* That is D1's rejected
option.

*Rejected: splitting `replay_at` into a public lot pass and a public mark pass.* One pass
instead of two, one source of truth, and it is the right answer if the double `replay()`
ever matters. Rejected for now because it widens the engine's public surface and makes the
call site carry the sequencing that `replay_at` currently owns, to save work that the
paragraph above shows is small.

**Implements:** §5.2.

### D3 — `calculate_lots` gets the same reorder

The undated path has the identical ordering defect and a worse failure mode (§2, final
paragraph). `calculate_lots` builds lots before it converts a price, and returns early when
nothing is open.

*Rejected: leaving the undated path alone.* It can 500 a whole portfolio today, and the
argument for fixing it in `replay_at` applies verbatim.

**Implements:** §5.3.

### D4 — `stats_engine`'s daily series is out of scope

`stats_engine.rs:193-208` is a different question. It sits inside a **daily series** loop and
back-fills every date in the window with a spot price. "Open at the window end" is the wrong
predicate there: a position bought before the window and sold inside it was open on every
day up to the sale, and skipping the fill would value those days at zero — moving
`portfolio_values`, `daily_returns` and `twr`. A change whose stated benefit is skipping a
provider call must not be able to move a figure on the performance series.

*Rejected: applying the same skip there.* It bundles a latency cleanup with a correctness
fix, asks a per-date question at a window-end predicate, and needs a grouping step the call
site does not have (that loop holds a `Vec<String>` of symbols while transactions are keyed
by `asset_id`, resolved ad hoc at `:249-252`).

**Implements:** nothing here. If the doomed fallback there is worth removing, it is its own
change with a per-date question and its own series-equality test.

### D5 — A closed position reports no provenance rather than a false one

`AssetTotals` already represents this: `price_date_used: Option<NaiveDate>` and
`price_source: Option<PriceSource>` (`schemas.rs:427-431`). The flat case sets both to `None`
and fills in the realized figures. `AssetTotals::empty` (`schemas.rs:657-673`) cannot be
reused as-is — it zeroes `realized_in_window` and `realized_cumulative` — so a second
constructor takes the realized figures from the replay.

The same applies to rows. `ReportRow::sold_lot` and `ReportRow::unmatched` currently receive
`Some(price_date_used)` and `Some(price_source)` (`analytics.rs:1045-1053`), and in the live
case the sell **is** inside the window, so rows exist. They carry `None`, and the CSV's
`price_date_used` / `price_source` cells go empty — `render_row` already maps them through
`unwrap_or_default()` (`report_csv.rs:139-140`, headers at `:35`). That is a
user-visible change to the tax CSV and §7 asserts it rather than inferring it.

*Rejected: keeping the doc comment unchanged to avoid regenerating artifacts.* The comment is
the `ToSchema` description and is reproduced verbatim in `docs/openapi/openapi.json:1635` and
`frontend/src/types/api.d.ts:250`, so widening it changes two CI-diffed artifacts. They are
regenerated with `cargo run --bin backend_rust -- --print-openapi` and
`npm run generate-types`, which is the documented procedure and cheaper than leaving a
comment that now describes a case it does not cover.

**Implements:** §6.

## 5. Changes

Four, in dependency order. §5.1 and §5.3 are independent of each other; §5.2 depends on
§5.1.

### 5.1 `replay_at` builds lots before it spends a price

Move the `Self::replay(...)` call (`tax_engine.rs:964`) above the `current_price_base` block
(`:944-962`) and return early when no lot has quantity:

```rust
let open: Vec<&InternalLot> = buy_lots.iter().filter(|l| l.qty > Decimal::ZERO).collect();
if open.is_empty() {
    return Ok(DatedReplay {
        open_lots: Vec::new(),
        sell_breakdowns,
        current_price_base: Decimal::ZERO,
        fx_rate_date_used: None,
    });
}
```

This is what makes a caller-supplied zero harmless, and it removes a doomed call the first
draft of this analysis missed: `current_price_base` converts the close at the valuation
date's rate, so a flat foreign-currency position would fetch a **rate** for something worth
nothing — and a missing rate fails the report the same way a missing price does.

**Side effect to accept:** for a foreign **open** position, a transaction-date rate error now
surfaces before the valuation-date one. Same 422 outcome, different message; recorded here so
the ordering is a decision rather than drift.

### 5.2 The report runs the engine before it asks a provider

In `build_tax_report`, per asset, the order becomes: `in_scope` check (`:951`) → **first
`replay_at` with `Decimal::ZERO`** → if `open_lots` is empty, push the flat `AssetTotals`,
push rows with `None` provenance, and `continue` → otherwise the FX pair prefetch
(`:959-978`), `resolve_close` (`:985`), and `replay_at` with the real close.

The prefetch must move **after** the first pass, not stay where it is. Left at `:959` it
still runs for a flat foreign-currency asset and still fails closed with
`missing.add_rate` (`:971-973`), which is the same refusal wearing a different hat.

`close`, `price_date_used` and `price_source` become `Option` at the four sites that consume
them: the `current_price` argument, and `ReportRow::sold_lot`, `unmatched` and `open_lot`
(`analytics.rs:1045-1058`). The row constructors already take `Option`
(`schemas.rs:569-571, 611-613, 633-635`).

### 5.3 `calculate_lots` gets the same reorder

Same shape as §5.1 at `tax_engine.rs:809-826`: `replay()` first, convert the price only if a
lot has quantity, and return the zero-market-value summary when none does. This is what stops
the undated route from 500-ing a portfolio over a closed position.

### 5.4 The undated portfolio route skips a price it cannot use

`analytics.rs:187` calls `get_price` for every asset on every portfolio open. With §5.3 in
place, a flat asset no longer needs it; skipping it removes a doomed provider call and a
`WARN: no price for …` line per open, and changes no figure, because the value it produced
was already discarded as zero at `:189-193`.

## 6. What the report shows

Nothing new. A flat asset's `AssetTotals` carries its realized figures, `market_value` 0,
`unrealized_at_end` 0, `price_date_used` null and `price_source` null. The doc comment at
`schemas.rs:427-431` widens from "no transaction at or before the window end" to "no open
position at the window end", and `openapi.json` and `api.d.ts` are regenerated to match (D5).

The frontend needs no change: the null close is already rendered as `—` at
`ReportControls.tsx:218`, and `AssetTotals` is not rendered as a table by any component
(`ReportAssetTotals` appears only in `frontend/src/types.ts:185-200`).

**Do not fabricate a zero close.** A row that says "priced at 0.00 from the database" is a
lie; a row that says "no close needed" is the truth.

## 7. Verification

- **The regression test for this bug.** A portfolio with a buy and a sell, and a pricing
  service that returns `PricingError::NoData` for that symbol. Assert the report
  **succeeds**, carries the realized figure, and reports `price_source: null`. Before the
  change this is a refused report; after it, a document. Seam:
  `common::offline_pricing_service()` / `build_rocket_pricing` with `seed_asset_currency`,
  `seed_transaction_at` and `seed_daily_prices`; `src/test_provider.rs`'s `MockYahoo`
  answers 404, which is what produces `NoData`. `check_pricing_seam.sh` fails the build if a
  test constructs `CurrencyService::new()`.
- **The FX variant.** A foreign-currency asset, flat at the window end, with the pair's rates
  seeded across the **transaction dates** and only the **valuation-date** rate unavailable.
  Assert success and `fx_rate_date_used: null`. The distinction is load-bearing: `replay()`
  converts every realized leg at its own transaction date (`tax_engine.rs:651-657`), so a
  fixture with no historical rates at all must still fail — that is correct behaviour, not
  this bug.
- **The CSV assertion.** The same flat asset through `report_csv.rs`: the
  `price_date_used` and `price_source` cells are empty for its sell rows. This is a shipped
  artifact of the changed case and is named rather than inferred.
- **The undated route.** A flat foreign-currency asset with no reachable rate: the portfolio
  route returns 200 with a zero market value, not a 500. Proves §5.3.
- **Existing test that changes.** `a_window_end_on_a_non_trading_day_reports_the_close_it_used`
  (`tests/tax_report_test.rs:459-485`) asserts `price_date_used` for every `asset_totals`
  entry and every row. Its `SOLDIT` fixture is flat at the window end, so its expectation
  becomes: `SOLDIT` carries null provenance, the still-open asset keeps
  `price_date_used == "2024-06-28"`. The test's purpose — that a non-trading day reports the
  close it actually used — is preserved for the asset that still has one.
- All eleven backend gates from `AGENTS.md`, plus the regenerated `openapi.json` and
  `api.d.ts` diffs. No migration, so no `.sqlx` regeneration and no `check_migrations.sh`
  change.

## 8. Risks

- **A position that is open but has no price still fails the report.** Correctly — an open
  position genuinely needs a mark. That is the delisted-security gap in §3, deliberately left
  in place rather than papered over with a zero.
- **A flat foreign-currency asset with no historical rates still fails.** `replay()` needs a
  rate at every transaction date to convert realized legs, and no reordering changes that.
  The residual is narrower than the original bug — it needs a genuinely unreachable rate
  history, not merely a dead current price — and it is correct: those legs cannot be converted.
- **Two `replay()` passes for every open asset.** Bounded by the transaction count, in-memory
  apart from rate lookups that are cached after the first pass (D2). If it ever shows up in a
  profile, D1's fallback is the lot-derived predicate and D2's is the split `replay_at`.
- **Rows lose provenance cells for closed positions.** Visible in the CSV, intended, and
  asserted in §7 rather than discovered in a tax document.

## 9. Landing order

One PR, four commits:

1. §5.1 inside `replay_at`, plus the FX regression test.
2. §5.2 at the report call site, plus the `NoData` regression test, the CSV assertion, and
   the updated expectation in `a_window_end_on_a_non_trading_day_reports_the_close_it_used`.
   This is where `No price for GTQ1` stops.
3. §5.3 in `calculate_lots`, plus the undated-route test.
4. §5.4, the undated route's skipped fetch. Dead-code-shaped and figure-neutral; last because
   nothing depends on it.
