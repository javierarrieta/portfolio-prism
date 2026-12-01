# A closed position must not need a live price

- **Date:** 2026-12-01
- **Status:** Spec under Goldfish review, round 2 repairs applied. Not approved for
  implementation; §8 carries the residual risks and §4 records what was rejected and why.
- **Symptom:** a dated tax report refuses to produce, listing `No price for GTQ1`
  (`frontend/src/components/ReportControls.tsx:90`), for a holding sold years before the
  report window and with no open position in it.
- **Related:** `2026-12-01-pricing-identity-design.md` §15 traced this from that document's
  motivating example. This spec fixes it; that spec is separate work and is **not** a
  prerequisite — nothing here depends on ISIN resolution, a venue, a provider symbol, or a
  schema change.
- **Implementation plan:** not yet written.
- **Review record:** `goldfish_review_report_closed-position.md` (repo root).

Claims marked *measured* were run 2026-12-01 against the code at `a4af2e1` or the live row.
Everything else in this document is a reading of the code at that commit, with the line
cited. No performance claim in this document is measured; where one would be needed, the
document says so and names what would settle it.

## 1. Problem statement

A tax report is a document the user needs and cannot get. The report refuses because it
demands a market price for a position that has been closed for years, and **the price it
demands would not have changed a single figure on the report.** The defect is an ordering
error — the report asks a provider for a close, and only afterwards discovers it had no open
lot to spend it on — and it appears at **three** call sites: the dated report
(`analytics.rs:985`), `calculate_lots` (`tax_engine.rs:809-826`), and the undated route's
price fetch (`analytics.rs:187`).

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
   at `:852`. The database read is a **narrow** window — `window_start` is computed at `:858`
   and passed to both reads at `:861` and `:871` — so cached history from the years the
   security was live does not satisfy it. The provider is asked. The provider has never heard
   of the symbol.
4. `CloseFailure::NoData` → `missing.add_price(&asset.symbol)` (`:988`) → the report is
   refused and the UI prints `No price for GTQ1`.
5. **The close is never used.** `replay_at` spends `current_price` on exactly two things —
   `market_value` and `unrealized_gain_loss` — and only for lots with `qty > Decimal::ZERO`
   (`tax_engine.rs:976-999`). `replay()`, which produces realized P&L, takes no price
   parameter at all (`tax_engine.rs:639-647`). A flat position has no open lot, so the
   missing close could not have changed anything.

The undated paths carry the same ordering defect with a harder failure. `calculate_lots`
converts the supplied price at `Utc::now()`'s rate (`tax_engine.rs:809-824`) **before** it
calls `replay()` (`:826`), and unlike `replay_at` it has no early return for an empty
transaction set. A rate failure there propagates and `undated_summary` maps any engine error
to `ReportError::internal` (`analytics.rs:197-210`, the `map_err` at `:210`) — a whole
portfolio **500**, not a WARN. So "the undated path is softer" is true of the price leg and
false of the rate leg.

## 3. Goals and non-goals

**Goals.**

- **G1.** A report window in which a position is closed produces a document, whether or not a
  **close** is reachable and whether or not the **valuation-date** rate is reachable. It does
  *not* promise success when the **transaction-date** rate history is unreachable: `replay()`
  converts every realized leg at its own date (`tax_engine.rs:651-657`), and a flat position
  by definition has sells. That refusal is correct and stays.
- **G2.** On the tax-report path, the engine is the only thing that decides whether a position
  is open. Scoped deliberately: `stats_engine` keeps its own model (D4).
- **G3.** A closed position reports no pricing provenance rather than a fabricated one, and no
  user-visible figure is changed to zero to achieve it.

**Non-goals.**

- Delisted-security handling for positions that are genuinely **open** — a manual final
  value, a "delisted" state, closing a position without a sell. A real gap, a separate
  product decision, and not this bug: this position was sold.
- Asset identity, ISIN resolution, venues, provider symbols. Separate spec.
- The two divergent currency suffix tables. Not implicated: the live row is `EUR` in a `EUR`
  portfolio, so `fx_applied` is false (`analytics.rs:944`) and no rate is fetched for this
  asset at all. That is corroborating evidence — it is why the failure named `missing_prices`
  and not `missing_rates`.
- `stats_engine`'s daily series, and the undated route's price fetch. See D4 and D7.
- Any schema change. See D5.

## 4. Decisions

Each decision names what it rejects, because the rejected option is the one the next reader
will reach for. `Implements:` points at a §5 change. A decision whose whole content is a
**refusal to change** implements nothing by construction; it is marked
`*Refusal:*` and names the change it removes, so the absence of a pointer is a stated fact
rather than a broken reference.

### D1 — The engine decides openness; nothing else does

`replay_at` already returns `open_lots`, already filtered on `qty > Decimal::ZERO`
(`tax_engine.rs:976-999`). The report computes "is anything open" *after* it has asked the
provider, when the answer it wants is the very next thing it produces. So the fix is an
ordering change, and the openness question is answered by the only code that defines it.

*Rejected: a scalar running-total predicate (BUY adds, SELL subtracts, SPLIT multiplies).*
Round 1 of this document specified exactly that and four reviewers broke it three different
ways. It has no lot-eligibility rule, so a sell dated before its buy leaves the engine
holding an open lot while the total nets to zero — and that is an existing fixture,
`test_sell_breakdown_before_any_buy_is_all_unmatched` (`tax_engine.rs:328-341`). It has no
floor, so an over-sell leaves a permanent negative offset that silently cancels a later
purchase. Both failures go the wrong way: an open position marked at zero, with no error.
`tax_report_test.rs`'s shared fixture over-sells by 10 units (`:247`), so the pathological
shape is already in the test data.

*Rejected: a predicate derived from the engine's own eligibility loop.* Correct, and the
runner-up. Rejected only because it is a new function whose equivalence must be proven and
pinned forever, where reordering costs no new code at all. If the two-pass cost of D2 ever
proves unacceptable, this is the fallback.

**Implements:** §5.1, §5.2.

### D2 — Call-site ordering; the prefetch stays where it is

At the report call site, run `replay_at` once with a zero price **before** the close is
resolved. If `open_lots` is empty, emit the flat row. Otherwise resolve the close and run
`replay_at` again with the real price.

The FX pair prefetch (`analytics.rs:958-978`) **stays before the first pass.** Round 2 of this
document argued that leaving it there was "the same refusal wearing a different hat". That
argument was wrong, and two reviewers said so independently: a flat position *has* sells,
sells have realized legs, and realized legs are converted at transaction-date rates
(`tax_engine.rs:651-657`). The prefetch is therefore not a doomed call for a flat asset — it
is the call that produces the figures the flat row must carry. Moving it would make the first
pass run **cold** against an unwarmed pair window, which is strictly worse, and would buy
nothing. What moves is only the **fail-closed decision**: the prefetch's `NoData` is captured
rather than reported immediately, and `missing.add_rate` is called only when the first pass
finds open lots.

The cost of running `replay()` twice for an open asset, stated honestly: `replay()`'s only
outbound work is one `get_rate` per transaction (`tax_engine.rs:651-657`), and a `get_rate`
miss persists what it fetches (`currency_service.rs:528`), so the second pass answers from
the database rather than the provider. **No numeric bound on that cost is claimed here.** The
in-memory cache cannot be the reason it is cheap — it holds one `FxSeries` per pair, each
fetch overwrites it, and `FxSeries::rate_at` refuses any date outside
`[window_start, window_end]` (`currency_service.rs:240-245`), so a transaction set spanning
years leaves only the last window resident. Whether the double pass matters at real
transaction volumes is **not measured** in this document; §8 records it as an open cost
question, and D1's fallback is what to reach for if it turns out to matter.

*Rejected: pulling `resolve_close` into the engine so the rule lives next to the lot logic.*
The sibling spec preferred this shape and it is the one-pass design. Rejected on layering
grounds that the sibling spec did not weigh: `resolve_close` owns the API's fail-closed
provenance taxonomy — `CloseFailure`, `PriceSource`, and the `missing_*` caps that bound the
error payload. Moving it into `tax_engine` moves that presentation policy into the engine
layer to save one `replay()` call.

**Implements:** §5.2.

### D3 — `calculate_lots` gets the same reorder, and says what its early return carries

The undated path has the identical ordering defect and a worse failure mode (§2, final
paragraph). `calculate_lots` builds lots before it converts a price, and returns early when
nothing is open. The early return is specified field by field, because "the zero-market-value
summary" is ambiguous in exactly the fields that matter:

| Field | Value when nothing is open | Why |
| --- | --- | --- |
| `market_value`, `unrealized_gain_loss` | `0` | no open lot to mark |
| `realized_pnl` | `sell_breakdowns.iter().map(\|b\| b.realized_pnl).sum()` | `test_sell_breakdowns_sum_to_asset_realized_pnl` (`tax_engine.rs:364`) uses a flat, over-sold fixture and asserts exactly this; a literal zero fails the suite |
| `current_price` | the caller's price, converted as today | it is a displayed, non-nullable column (D6) — zeroing it is the fabrication §6 forbids |
| `tax_lots`, `average_cost`, `current_shares` | as today, from the open-lot set (empty) | unchanged behaviour |

*Rejected: leaving the undated path alone.* It can 500 a whole portfolio today, and the
argument for fixing it in `replay_at` applies verbatim.

*Rejected: zeroing `current_price` in the early return.* See D6.

**Implements:** §5.3.

### D4 — `stats_engine`'s daily series is out of scope

`stats_engine.rs:191-207` is a different question. It back-fills every date in the window
with a spot price, in a loop that runs **before** the per-date series loop (which starts at
`:245`). "Open at the window end" is the wrong predicate there: a position bought before the
window and sold inside it was open on every day up to the sale, and skipping the fill would
value those days at zero — moving `portfolio_values`, `daily_returns` and `twr`. A change
whose stated benefit is skipping a provider call must not be able to move a figure on the
performance series.

*Rejected: applying the same skip there.* It bundles a latency cleanup with a correctness
fix, asks a per-date question at a window-end predicate, and needs a grouping step the call
site does not have (that loop holds a `Vec<String>` of symbols while transactions are keyed
by `asset_id`, resolved ad hoc at `:248` and `:233`).

**Recorded here, deferred from this change:** the same block is not merely a doomed call. When
`get_price` fails it yields `Decimal::ZERO` and the fallback inserts nothing, so a
delisted-but-**open** position is already valued at zero on every day of the performance
series, silently moving `twr`. That is a live defect of the same family as this spec's, with a
larger blast radius (a wrong number rather than a refusal), and it needs its own change with a
per-date question and a series-equality test. It is **not** fixed by anything in §5.

**Refusal:** the `stats_engine` half of the provider-call cleanup. Consolidating its scalar
quantity model (`:216-262`, floor at `:255`) onto the engine is a roadmap item, not a
condition of this change.

### D5 — A closed position reuses `AssetTotals::empty` and overrides two fields

`AssetTotals::empty` (`schemas.rs:657-673`) already produces the flat shape — zero market
value, zero unrealized, `None` provenance, `fx_applied`/`split_applied` carried through. It
differs from what this case needs in exactly two fields, `realized_in_window` and
`realized_cumulative`. So the flat row is `empty(...)` plus those two assignments, not a new
constructor.

A new constructor was rejected on two grounds. It would re-list fourteen initializers to
change two values, and it could not be written from `DatedReplay` alone: `realized_in_window`
is not in the replay — it is `sell_breakdowns` filtered by the call site's `in_window`
closure (`analytics.rs:1019-1021`), which needs `requested_from`. Any constructor taking
`&DatedReplay` would have to take the filter or two pre-summed decimals as well, at which
point it is the assignment with extra steps.

The flat row's provenance is then: `price_date_used` `None`, `price_source` `None`,
`fx_rate_date_used` `None` (set only inside the block §5.1 skips). The third of those is a
consequence worth stating: for a flat **foreign** asset the realized legs genuinely *were*
converted at transaction-date rates, and the CSV still prints those figures while its
`fx_rate_date_used` cell goes empty. That is defensible — the column means "the rate that
marked this position", and nothing marked it — but it is the kind of null that reads as a
regression, so §6 says it out loud.

*Rejected: keeping the doc comment unchanged to avoid regenerating artifacts.* The comment is
the `ToSchema` description (`schemas.rs:427-428`) and is reproduced verbatim in
`docs/openapi/openapi.json:1635` and `frontend/src/types/api.d.ts:250`, so widening it
changes two CI-diffed artifacts. They are regenerated with
`cargo run --bin backend_rust -- --print-openapi` and `npm run generate-types`.

**Implements:** §5.2, §5.4.

### D6 — No user-visible figure is changed to zero, and the change is documented

`AssetTaxSummary.current_price` (`schemas.rs:194`) is a non-`Option` `Decimal` rendered in
two surfaces — `PortfolioDetail.tsx:377` and, under a `Price` column header, the **printable
statement** at `PortfolioStatement.tsx:80,91`. A closed holding that still has a reachable
price prints that price today. Zeroing it would put `0.00` on a printed page, which is the
fabrication §6 forbids, in the one field that cannot express "no close needed" without a type
change this spec does not propose. Hence D3's field table.

*Rejected: skipping the undated route's `get_price` to save a doomed call.* Round 2 of this
document proposed it as "figure-neutral". It is not: on the success arm the fetched price
reaches `current_price` (`tax_engine.rs:876`), so skipping the fetch is what turns a real
price into a zero. It also has no mechanism — flatness is only knowable after `replay()` runs,
so the only cheap predicate at that call site is the scalar D1 rejects, on the hottest path in
the app (`analytics.rs:170-171`). And D4 defers the identical cleanup in `stats_engine` on
the grounds that a latency change must not be able to move a figure; that standard applies
here too.

**Refusal:** the undated route keeps its `get_price` call at `analytics.rs:187` and its WARN
substitution. One provider call per portfolio open remains; no figure changes.

**Implements:** §5.3, §5.4.

## 5. Changes

Three code changes and one artifact change, in dependency order. §5.1 and §5.3 are
independent of each other; §5.2 depends on §5.1; §5.4 is documentation and lands with §5.2.

### 5.1 `replay_at` builds lots before it spends a price

Move the `Self::replay(...)` call (`tax_engine.rs:964`) above the `current_price_base` block
(`:944-962`) and return early when no lot has quantity:

```rust
if !buy_lots.iter().any(|lot| lot.qty > Decimal::ZERO) {
    return Ok(DatedReplay {
        open_lots: Vec::new(),
        sell_breakdowns,
        current_price_base: Decimal::ZERO,
        fx_rate_date_used: None,
    });
}
```

`current_price_base` is a non-`Option` `Decimal`, so the flat case returns a zero that is
indistinguishable from a real zero close to any future caller. That matches the existing
empty-window early return (`tax_engine.rs:925-932`), which already does this, so the
convention is consistent — but it is the trap §6 warns about, and it is why the flat case must
be decided by the caller that knows the position is flat rather than inferred from this field.

This is what makes a caller-supplied zero harmless, and it removes a doomed call the first
draft of this analysis missed: `current_price_base` converts the close at the valuation
date's rate, so a flat foreign-currency position would fetch a **rate** for something worth
nothing.

**Two side effects to accept, both recorded in §8:** for a foreign **open** position a
transaction-date rate error now surfaces before the valuation-date one (same 422, different
message); and for a flat foreign asset with no transaction-date rates the failure now arrives
through `replay()`'s error arm (`analytics.rs:1002-1014`) rather than the prefetch, so the
payload's classification can shift from `missing_prices` to `missing_rates`.

### 5.2 The report runs the engine before it resolves a close

In `build_tax_report`, per asset, the order becomes: `in_scope` check (`:951`) → FX pair
prefetch (`:958-978`), with its `NoData` **captured, not reported** → **first `replay_at`
with `Decimal::ZERO`** → if `open_lots` is empty and the prefetch failed, call
`missing.add_rate` now; if `open_lots` is empty and the prefetch was fine, resolve nothing and
mark the asset flat → otherwise `resolve_close` (`:985`) and `replay_at` with the real close.

**There is no `continue`.** The per-asset tail — the row pushes, the five `totals.*`
accumulations (`analytics.rs:1063-1067`), and the `asset_totals.push` (`:1070`) — runs once,
after the branch. Round 2 of this document specified a `continue` in the flat branch, which
would have skipped the rollup and silently dropped every closed position's realized P&L out
of `report.totals` — the same class of silent money bug this spec exists to remove.
`tax_report_test.rs:347-350` asserts the rollup equals the sum of `asset_totals`, so the
suite would catch it, but the change list must not depend on the suite to notice a step it
omitted. Whether the tail is extracted into a helper or the branch only sets `close` to
`None` is the implementer's choice; the requirement is that the accumulation happens exactly
once per in-scope asset.

Concretely: `close`, `price_date_used` and `price_source` become `Option` locals, the flat
branch leaves them `None`, and the existing row calls pass them through at
`analytics.rs:1045-1060`. The row constructors already take `Option`
(`schemas.rs:569-571, 611-613, 633-635`); `replay_at`'s `current_price` parameter stays a
`Decimal` and takes `close.unwrap_or(Decimal::ZERO)`.

**Deadline.** `build_tax_report`'s doc comment (`analytics.rs:884-897`) states the contract
as "one pair prefetch, then one close, each preceded by a deadline check", with the two
`expired()` guards at `:960-962` and `:981-983`. The first pass sits between them and can make
outbound `get_rate` calls, so the guard at `:981` now bounds both the first pass and the
close, and the comment's sentence is updated to name the engine pass. `the_deadline_fails_closed_instead_of_returning_a_partial_report`
(`tax_report_test.rs:815`) passes either way, so nothing in the suite enforces this; it is a
stated decision, not drift.

### 5.3 `calculate_lots` gets the same reorder

Same shape as §5.1 at `tax_engine.rs:809-826`: `replay()` first, convert the price only if a
lot has quantity, and return the summary with the field values D3's table specifies. This is
what stops the undated route from 500-ing a portfolio over a closed position.

### 5.4 Artifacts this change forces

- **`docs/release-notes/` entry.** The repo has a live convention here (four entries; review
  lane `2026-11-24-pr77-mcp-implementation` faulted a prior change precisely for lacking one).
  Three user-visible changes to state: a report that refused now produces; the tax CSV's
  `price_date_used`, `price_source` and `fx_rate_date_used` cells go empty for closed
  positions; and the 422 message ordering shifts.
- **Correct `docs/release-notes/2026-11-30-provider-404-is-no-data.md`.** It currently tells
  the operator, for this exact `GTQ1` case, "give the asset a ticker the provider resolves,
  or record a price for it, and the report is produced." For a closed position that advice is
  now obsolete.
- **Correct `docs/roadmap/pricing-identity.md`.** It frames the same refusal as the identity
  problem; §15 of the sibling spec established it is not.
- **Regenerate `docs/openapi/openapi.json` and `frontend/src/types/api.d.ts`** after widening
  the `AssetTotals` doc comment (D5).

## 6. What the report shows

A flat asset's `AssetTotals` carries its realized figures, `market_value` 0,
`unrealized_at_end` 0, `cost_basis` 0 (it sums over open lots), and all three provenance
fields — `price_date_used`, `fx_rate_date_used`, `price_source` — null. The doc comment at
`schemas.rs:427-428` widens from "no transaction at or before the window end" to "no open
position at the window end".

**The provenance columns change meaning.** They used to mean "the close that priced this
asset"; for a flat position they mean "no close was needed", and are indistinguishable in the
CSV from "no transaction in scope". The distinction is recoverable by inference — null
`price_source` alongside non-null `realized_pnl` means no close was needed — and a
`PriceSource::NotApplicable` sentinel was rejected as a schema change (§3) for a column whose
null already carries the information. §8 records the ambiguity rather than pretending it away.

The dated-report frontend needs no change: a null close renders as `—` at
`ReportControls.tsx:218`, and no component renders `AssetTotals` as a table
(`ReportAssetTotals` appears only in `frontend/src/types.ts:185-200` and `:250`). The undated
surfaces are unchanged by design (D6).

`agent/tools.rs:530` returns `build_tax_report`'s payload verbatim to the MCP tool, so the
new success case and the null provenance land there too.

**Do not fabricate a zero close.** A row that says "priced at 0.00 from the database" is a
lie; a row that says "no close needed" is the truth.

## 7. Verification

- **The regression test for this bug.** A portfolio with a buy and a sell, and the default
  offline mock, which 404s every symbol (`tests/common/mod.rs:105-107`, `build_rocket`;
  `src/test_provider.rs:69-73` maps 404 to `NoData`). Assert the report **succeeds**, carries
  the realized figure, and reports `price_source: null`. **Also assert
  `report.totals.realized_in_window` and `realized_cumulative`** — the asset-level assertion
  alone would pass while the rollup silently dropped the figure (§5.2). Seam:
  `seed_asset_currency`, `seed_transaction_at`, `seed_daily_prices`.
  `check_pricing_seam.sh` fails the build if a test constructs `CurrencyService::new()`.
- **The invariant guard against over-skipping.** The dangerous regression is an **open**
  position classified flat and silently valued at zero. That guard already exists:
  `an_unpriceable_symbol_is_a_422_that_names_the_symbol` (`tax_report_test.rs:863`) uses a
  buy-only, still-open `GTQ1` fixture and asserts the 422. It must keep passing unchanged;
  it is the test that distinguishes this change from "stop failing on missing prices".
- **The FX variant.** A foreign-currency asset, flat at the window end, with the pair's rates
  seeded across the **transaction dates** and only the **valuation-date** rate unavailable.
  Assert success and `fx_rate_date_used: null`. The distinction is load-bearing: `replay()`
  converts every realized leg at its own transaction date (`tax_engine.rs:651-657`), so a
  fixture with no historical rates at all must still fail — that is correct behaviour, not
  this bug. This is a **route-level** test and therefore belongs with §5.2, not with §5.1.
- **The CSV assertion.** The same flat asset through `report_csv.rs`: the
  `price_date_used`, `price_source` and `fx_rate_date_used` cells are empty for its sell rows
  (`report_csv.rs:35` headers, `:139-141` rendering). This is a shipped artifact of the
  changed case and is named rather than inferred.
- **The undated route.** A flat foreign-currency asset with transaction-date rates seeded and
  **no row within `PRICE_WINDOW_FRESH_DAYS` of today**, so only the `Utc::now()` mark lookup
  (`tax_engine.rs:816-818`) fails. Assert 200 with a zero market value and a **non-zero**
  `realized_pnl`, not a 500. Proves §5.3 and D3's field table.
- **Existing tests that change.**
  - `a_window_end_on_a_non_trading_day_reports_the_close_it_used`
    (`tests/tax_report_test.rs:459-485`) asserts `price_date_used` for every `asset_totals`
    entry **and every row** (`:481`, `:484`), and its flat `SOLDIT` produces an `UNMATCHED`
    row (`:516-519`). Its expectation becomes: `SOLDIT` carries null provenance on its totals
    **and its rows**, the still-open asset keeps `price_date_used == "2024-06-28"`. The
    test's purpose — that a non-trading day reports the close it used — is preserved for the
    asset that still has one.
  - `tax_report_test.rs:306` (dated `realized_cumulative` equals undated `realized_pnl` for
    flat `SOLDIT`) and `fx_pricing_test.rs:114` (flat fixture, asserts `realized_pnl`) must
    keep passing — they are what D3's `realized_pnl` row of the field table is for.
  - `tax_engine.rs:106` and `tax_engine.rs:364` (flat and over-sold unit fixtures asserting
    realized figures) likewise.
  - `report_csv_test.rs:443 a_window_with_no_rows_is_a_header_and_nothing_else` has a
    fully-sold `QUIET` fixture and asserts `asset_totals[0].realized_cumulative != 0`; it is
    the de-facto regression test for D5 and must keep passing.
  - Verified as **not** breaking, so the implementer does not over-fix:
    `the_window_selects_the_sells_but_not_the_lots_behind_them`,
    `a_same_currency_asset_never_reports_a_rate_date`,
    `a_missing_fx_pair_is_a_422_that_names_the_pair_not_a_symbol`,
    `a_provider_outage_is_still_a_503_and_names_no_symbol`,
    `the_deadline_fails_closed_instead_of_returning_a_partial_report`.
- **Frontend:** `npm run generate-types` then `npm run lint` and `npm test`, alongside the
  `api.d.ts` diff.
- All eleven backend gates from `AGENTS.md`. No migration, so no `.sqlx` regeneration and no
  `check_migrations.sh` change.

## 8. Risks

- **A position that is open but has no price still fails the report.** Correctly — an open
  position genuinely needs a mark. That is the delisted-security gap in §3, deliberately left
  in place rather than papered over with a zero.
- **A flat foreign-currency asset with no transaction-date rate history still fails**, on both
  routes: the dated route with a 422, and the undated route with a whole-portfolio **500**
  (`analytics.rs:197-210`) — a larger blast radius than the bug being fixed. `replay()` needs
  a rate at every transaction date to convert realized legs, and no reordering changes that.
  The residual is narrower than the original bug — it needs genuinely unreachable rate
  history, not merely a dead current price — and it is correct: those legs cannot be converted.
- **The failure classification can shift for a flat foreign asset** (D5, §5.1): a case that
  reported `missing_prices` may now report `missing_rates`, because the failure arrives
  through `replay()` instead of the prefetch. Same refusal, different item in the payload, and
  the same-currency regression test cannot observe it. Recorded rather than asserted away.
- **Two `replay()` passes for every open asset.** Bounded by the transaction count; the second
  pass answers rate lookups from persisted rows rather than the provider (§5.2). **Not
  measured.** If it shows up in a profile, the settlement is a benchmark on a
  many-year, many-transaction foreign-currency asset, and D1's fallback is the lot-derived
  predicate.
- **Rows lose provenance cells for closed positions, and those columns now mean two things**
  (§6). Visible in the CSV, intended, and asserted in §7 rather than discovered in a tax
  document.
- **`stats_engine` still silently values a delisted-but-open position at zero**, moving `twr`
  (D4). Unfixed by this change and larger in consequence than what this change fixes.

## 9. Landing order

One PR, three commits:

1. §5.1 inside `replay_at`. No route-level behaviour change yet, so this commit is the engine
   reorder plus a `replay_at` unit test that a zero price with no open lots returns zero
   market value and no rate date.
2. §5.2 at the report call site, plus the `NoData` regression test (with the `report.totals`
   assertion), the FX route test, the CSV assertion, the updated expectation in
   `a_window_end_on_a_non_trading_day_reports_the_close_it_used`, and §5.4's artifacts. This is
   where `No price for GTQ1` stops.
3. §5.3 in `calculate_lots`, plus the undated-route test.
