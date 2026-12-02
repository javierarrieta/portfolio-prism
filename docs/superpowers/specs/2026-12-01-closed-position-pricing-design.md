# A closed position must not need a live price

- **Date:** 2026-12-01
- **Status:** Spec under Goldfish review, round 3 repairs applied. Not approved for
  implementation; §8 carries the residual risks and §4 records what was rejected and why.
- **Symptom:** a dated tax report refuses to produce, listing `No price for GTQ1`
  (`frontend/src/components/ReportControls.tsx:91`), for a holding sold years before the
  report window and with no open position in it.
- **Related:** `2026-12-01-pricing-identity-design.md` §15 traced this from that document's
  motivating example. This spec fixes it; that spec is separate work and is **not** a
  prerequisite — nothing here depends on ISIN resolution, a venue, a provider symbol, or a
  schema change.
- **Follow-ups:** §10. Three defects are recorded here and deliberately not fixed.
- **Implementation plan:** not yet written.
- **Review record:** `goldfish_review_report_closed-position.md` (repo root).

Claims marked *measured* were run 2026-12-01 against the code at `a4af2e1` or the live row.
Everything else is a reading of the code at that commit, with the line cited. No performance
claim in this document is measured, and none needs to be: §8 explains why.

## 1. Problem statement

A tax report is a document the user needs and cannot get. The report refuses because it
demands a market price for a position that has been closed for years, and **the price it
demands would not have changed a single figure on the report.** The report asks a provider for
a close, and only afterwards discovers it had no open lot to spend it on.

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

There is a second, quieter half to the same ordering error, and it is **out of scope** (D5):
`calculate_lots` converts its price at `Utc::now()`'s rate (`tax_engine.rs:809-824`) before
it calls `replay()` (`:826`), so on the undated route a rate failure for a closed position
propagates and `undated_summary` maps any engine error to `ReportError::internal`
(`analytics.rs:197-209`, the `map_err` at `:209`) — a whole-portfolio **500**. It is a
different symptom, on a different route, reachable only for foreign-currency assets, and only
partially fixable: `replay()` genuinely needs a rate at every transaction date. §10 files it.

## 3. Goals and non-goals

**Goals.**

- **G1.** A report window in which a position is closed produces a document, whether or not a
  **close** is reachable.
- **G2.** On the tax-report path, the engine is the only thing that decides whether a position
  is open. Scoped deliberately: `stats_engine` keeps its own model (D4).
- **G3.** A closed position reports no pricing provenance rather than a provenance that priced
  nothing — and no user-visible figure is changed to zero to achieve it.

**Non-goals.**

- Delisted-security handling for positions that are genuinely **open** — a manual final
  value, a "delisted" state, closing a position without a sell. A real gap, a separate
  product decision, and not this bug: this position was sold.
- Asset identity, ISIN resolution, venues, provider symbols. Separate spec.
- The two divergent currency suffix tables. Not implicated: the live row is `EUR` in a `EUR`
  portfolio, so `fx_applied` is false (`analytics.rs:944`) and no rate is fetched for this
  asset at all. That is corroborating evidence — it is why the failure named `missing_prices`
  and not `missing_rates`.
- The undated route (D5, §10), `stats_engine`'s daily series (D4, §10), and the pair-prefetch
  over-refusal (D2, §10).

## 4. Decisions

Each decision names what it rejects. `Implements:` points at a §5 change. A decision whose
whole content is a **refusal to change** implements nothing by construction; it is marked
`*Refusal:*` and names the change it removes, so the absence of a pointer is a stated fact
rather than a broken reference.

### D1 — The engine decides openness; nothing else does

`replay_at` already returns `open_lots`, already filtered on `qty > Decimal::ZERO`
(`tax_engine.rs:976-999`). The report computes "is anything open" *after* it has asked the
provider, when the answer it wants is the very next thing it produces. So the openness
question is answered by the only code that defines it.

*Rejected: a scalar running-total predicate (BUY adds, SELL subtracts, SPLIT multiplies).*
It has no lot-eligibility rule, so a sell dated before its buy leaves the engine holding an
open lot while the total nets to zero — and that is an existing fixture,
`test_sell_breakdown_before_any_buy_is_all_unmatched` (`tax_engine.rs:327-339`). It has no
floor, so an over-sell leaves a permanent negative offset that silently cancels a later
purchase. Both failures go the wrong way: an open position marked at zero, with no error.
`tax_report_test.rs`'s shared fixture over-sells by 10 units (`:247`), so the pathological
shape is already in the test data.

*Rejected: a predicate derived from the engine's own eligibility loop.* Correct, and
unnecessary: D2's probe calls `replay_at` itself, so there is nothing to predict.

**Implements:** §5.1, §5.2.

### D2 — Handle the missing close when it fails; do not restructure the working path

`resolve_close` is called where it is called today. When it returns `NoData`, the report asks
the engine — with a zero price — whether anything was open at the window end. If nothing was,
the asset gets a flat row and the report proceeds. If something was, `missing.add_price` fires
exactly as today.

This is a **failure-driven** design: behaviour changes only in the state that currently
refuses, and the path that works today is untouched. An open asset runs `replay()` exactly
once, as today. A flat asset runs it twice only in the case where the close fetch had already
failed, which is the case being fixed.

*Rejected: a two-pass structure — probe with a zero price before resolving the close, for
every asset.* It was this document's design for two rounds. Rejected because it restructured
the working path to buy something the failure-driven shape gets for free: it runs `replay()`
twice for **every open asset in every report**, it required capturing and deferring the FX
pair prefetch's `NoData`, and it moved the per-transaction rate calls outside the deadline
guard at `analytics.rs:981`. Its user-visible benefit over D2 is one avoided provider call for
a recently-closed asset — and uniform null provenance, which D3 shows is a property of the
flat branch, not of deciding flatness in advance.

*Rejected: making the pair prefetch's `NoData` conditional on openness too.* The prefetch
(`analytics.rs:959-979`) refuses a report whenever the pair is not fresh at `window.to`, even
when the database already holds every rate the legs need. That is wrong — but it is wrong for
**open** positions as well as flat ones, so fixing it is a second, larger defect, not a
sub-task of this one. Recorded in §10. Manufacturing it in a test and then fixing it here
would have grown a branch to satisfy a fixture.

*Rejected: pulling `resolve_close` into the engine so the rule lives next to the lot logic.*
The sibling spec preferred this shape. Rejected on layering grounds it did not weigh:
`resolve_close` owns the API's fail-closed provenance taxonomy — `CloseFailure`, `PriceSource`,
and the `missing_*` caps that bound the error payload. Moving it into `tax_engine` moves
presentation policy into the engine layer.

**Implements:** §5.2.

### D3 — The flat row is the existing struct literal with `Option` locals

`price_date_used` and `price_source` become `Option` locals at the report call site; the flat
case leaves them `None`; the existing `AssetTotals { … }` literal (`analytics.rs:1070`) and the
existing row calls (`:1045-1061`) pass them through. The row constructors already take
`Option` (`schemas.rs:569-571, 611-613, 633-635`).

*Rejected: a second `AssetTotals` constructor.* `AssetTotals::empty` (`schemas.rs:657-673`)
already produces the flat shape and differs in only `realized_in_window` and
`realized_cumulative`, but a constructor could not be written from `DatedReplay` alone:
`realized_in_window` is not in the replay — it is `sell_breakdowns` filtered by the call
site's `in_window` closure (`analytics.rs:1019-1021`), which needs `requested_from`.

*Rejected: reusing `AssetTotals::empty` for the flat row.* Its own doc comment
(`schemas.rs:655-656`) promises "an asset with **nothing dated at or before the window end**".
A closed-but-transacted asset is exactly what that comment excludes, so reusing it would make
the comment false — and the `Option`-locals shape makes it unnecessary anyway. `empty()` stays
the out-of-scope constructor at `:952-956` and its comment stays true.

**Implements:** §5.2.

### D4 — `stats_engine`'s daily series is out of scope

`stats_engine.rs:192-209` is a different question. It back-fills every date in the window
with a spot price, in a loop that runs **before** the per-date series loop (which starts at
`:246`). "Open at the window end" is the wrong predicate there: a position bought before the
window and sold inside it was open on every day up to the sale, and skipping the fill would
value those days at zero — moving `portfolio_values`, `daily_returns` and `twr`. A change
whose stated benefit is skipping a provider call must not be able to move a figure on the
performance series.

*Rejected: applying the same skip there.* It bundles a latency cleanup with a correctness fix,
asks a per-date question at a window-end predicate, and needs a grouping step the call site
does not have (that loop holds a `Vec<String>` of symbols while transactions are keyed by
`asset_id`, resolved ad hoc at `:249` and `:234`).

**Recorded, deferred to §10:** the same block is not merely a doomed call. When `get_price`
fails it yields `Decimal::ZERO` and the fallback inserts nothing, so a delisted-but-**open**
position is already valued at zero on every day of the performance series, silently moving
`twr`. That is a live defect of the same family as this spec's, with a larger blast radius — a
wrong number rather than a refusal — and it needs its own change with a per-date question and a
series-equality test. Nothing in §5 fixes it, so §10 gives it a home outside this document.

**Refusal:** the `stats_engine` half of the provider-call cleanup, and consolidating its scalar
quantity model (`:216-262`, floor at `:255`) onto the engine.

### D5 — The undated route is out of scope

`calculate_lots` has the same ordering defect (§2, final paragraph) and a worse failure mode.
It is not fixed here.

*Rejected: fixing it in this change.* It is a different symptom (a whole-portfolio 500, not a
`missing_prices` refusal), on a different route, reachable only for **foreign-currency**
assets — the reported case is `EUR`/`EUR` and never touches it — and it is only partially
fixable, because `replay()` needs a rate at every transaction date and a flat foreign asset
with unreachable rate history still cannot be reported. Specifying it properly requires
deciding what `AssetTaxSummary.current_price` means for a closed position: it is a
non-`Option` `Decimal` printed under a `Price` column on the **printable statement**
(`PortfolioStatement.tsx:80,91`) and in `PortfolioDetail.tsx:377`, and the three candidate
answers — converted, unconverted, or zero — are respectively a 500, a wrong-currency figure,
and a fabrication. That decision deserves its own page, not a field table inside this one.

**Refusal:** any change to `calculate_lots`, `undated_summary`, or the undated route's
`get_price` at `analytics.rs:187`.

### D6 — The user-visible change is documented

Three user-visible changes: a report that refused now produces; the tax CSV's
`price_date_used`, `price_source` and `fx_rate_date_used` cells go empty for closed positions;
and the `AssetTotals` doc comment widens, which regenerates two CI-diffed artifacts.

**Implements:** §5.3.

## 5. Changes

Two code changes and one artifact change. §5.2 depends on §5.1.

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

This is what makes a caller-supplied zero harmless, and it removes a call this analysis
initially missed: `current_price_base` converts the close at the valuation date's rate, so
without it a flat foreign-currency position fetches a **rate** for something worth nothing —
and a missing rate fails the report the same way a missing price does. With it, a flat asset
never fetches a valuation-date rate, whatever close it was handed.

The shape matches the existing empty-window early return (`tax_engine.rs:925-932`), which
already returns `current_price_base: Decimal::ZERO`. That field is a non-`Option` `Decimal`, so
a zero is indistinguishable from a real zero close to a future caller; the flat case must be
decided from `open_lots.is_empty()`, never from this field.

**One consequence:** for a foreign **open** position, a transaction-date rate error now
surfaces before the valuation-date one. Both end in the same `missing.add_rate(pair)` call and
`MissingItems::add_rate` dedupes per pair (`analytics.rs:564-568`), so the 422 payload is
unchanged; only which failure is reached first differs.

### 5.2 The report asks whether anything was open before it refuses

At `analytics.rs:985`, `resolve_close`'s `NoData` arm stops being terminal:

```rust
Err(CloseFailure::NoData) => {
    let probe = replay_at(txs, window.to, window.to, Decimal::ZERO, /* … */).await;
    if probe.open_lots().is_empty() { /* fall through to the shared tail, unpriced */ }
    else { missing.add_price(&asset.symbol); continue; }   // today's behaviour
}
```

The probe's error is handled by the same three-branched arm the existing `replay_at` call uses
(`analytics.rs:1002-1014`: `sqlx::Error` → 500, `PricingError::ProviderUnavailable` → 503,
anything else → `missing.add_rate` + `continue`); extract it or duplicate it, but the first
pass must not swallow a provider outage into a flat row.

**The per-asset tail runs exactly once.** The row pushes, the five `totals.*` accumulations
(`analytics.rs:1064-1068`) and the `asset_totals.push` (`:1070`) are shared by every
non-skipped asset, and the flat case reaches them with `close`, `price_date_used` and
`price_source` left `None` (D3). Two `continue` statements stay as they are — the prefetch's
(`:973`) and the replay error arm's (`:1014`) — and no new one is introduced.

**Deadline: unchanged.** The probe sits where `resolve_close`'s failure was already handled,
inside the region bounded by the guards at `:960-962` and `:981-983`. Its per-transaction
`get_rate` calls fall past the last check exactly as `replay()`'s already do, which
`build_tax_report`'s doc comment (`analytics.rs:881-898`) already concedes in its own words.

### 5.3 Artifacts this change forces

- **`docs/release-notes/` entry.** The repo has a live convention here (four entries; review
  lane `2026-11-24-pr77-mcp-implementation` faulted a prior change precisely for lacking one).
  State the three user-visible changes from D6.
- **Correct `docs/release-notes/2026-11-30-provider-404-is-no-data.md`.** It tells the
  operator, for this exact `GTQ1` case, "give the asset a ticker the provider resolves, or
  record a price for it, and the report is produced." For a closed position that advice is now
  obsolete.
- **Correct `docs/roadmap/pricing-identity.md`.** It frames the same refusal as the identity
  problem; §15 of the sibling spec established it is not.
- **New roadmap entry for D4's `stats_engine` defect**, referenced from D4. It is the most
  consequential finding in this document and must not be lost when the spec is archived.
- **Regenerate `docs/openapi/openapi.json` and `frontend/src/types/api.d.ts`** after widening
  the `AssetTotals` doc comment (`schemas.rs:427-428`, reproduced verbatim at
  `openapi.json:1635` and `api.d.ts:250`).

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

Because flatness is decided from `open_lots` and not from whether the close happened to be
reachable, the rule is **uniform**: a position closed last week with a perfectly reachable
close reports the same nulls as one closed in 2022. The close it resolved is discarded, because
nothing was priced with it.

The dated-report frontend needs no change: a null close renders as `—` at
`ReportControls.tsx:218`, and no component renders `AssetTotals` as a table
(`ReportAssetTotals` appears only in `frontend/src/types.ts:185-200` and `:250`).
`agent/tools.rs:530` returns `build_tax_report`'s payload verbatim to the MCP tool, so the new
success case and the null provenance land there too.

**Do not fabricate a zero close.** A row that says "priced at 0.00 from the database" is a lie;
a row that says "no close needed" is the truth.

## 7. Verification

- **The regression test for this bug.** A **same-currency** asset (as the live case is) with a
  buy and a sell, against the default offline mock, which 404s every symbol
  (`tests/common/mod.rs:105-107`, `build_rocket`; `src/test_provider.rs:69-73` maps 404 to
  `NoData`). Assert the report **succeeds**, carries the realized figure, and reports
  `price_source: null`. **Also assert `report.totals.realized_in_window` and
  `realized_cumulative`** — the asset-level assertion alone would pass while the rollup
  silently dropped the figure. New test in `tests/tax_report_test.rs`.
- **The uniformity test.** A flat asset whose close **is** reachable (seed daily prices through
  `window.to`). Assert success and `price_source: null` — the resolved close is discarded, not
  reported. This is what distinguishes D2 from "stop failing on missing prices".
- **The invariant guard against over-skipping.** The dangerous regression is an **open**
  position classified flat and silently valued at zero. That guard already exists:
  `an_unpriceable_symbol_is_a_422_that_names_the_symbol` (`tax_report_test.rs:864`) uses a
  buy-only, still-open `GTQ1` fixture and asserts the 422. It must keep passing unchanged.
- **The FX case.** A foreign-currency asset, flat at the window end, with the pair seeded
  **fresh at `window.to`** so the prefetch succeeds. Assert success and
  `fx_rate_date_used: null`. Note what this does *not* test: it cannot test "the valuation-date
  rate is unreachable while the legs' rates are available", because the prefetch and
  `get_rate`'s database path apply the same `stored_window_is_fresh` rule to the same rows
  (`currency_service.rs:74-76, 818-822`), so that state is not constructible at the route.
  A flat foreign asset whose pair is stale at `window.to` still fails, via the prefetch — the
  pre-existing over-refusal in §10.
- **The CSV assertion.** The same flat asset through `report_csv.rs`: the `price_date_used`,
  `price_source` and `fx_rate_date_used` cells are empty for its sell rows (`report_csv.rs:35`
  headers, `:139-141` rendering).
- **Existing tests that change.**
  - `a_window_end_on_a_non_trading_day_reports_the_close_it_used`
    (`tests/tax_report_test.rs:459-486`) asserts `price_date_used` (`:480`) **and**
    `price_source == "database"` (`:481`) for every `asset_totals` entry, and `price_date_used`
    on every row (`:483-485`); its flat `SOLDIT` produces an unmatched row in that loop. Its
    expectation becomes: `SOLDIT` carries null provenance on its totals **and its rows**, the
    still-open asset keeps `price_date_used == "2024-06-28"`. The test's purpose — that a
    non-trading day reports the close it used — is preserved for the asset that still has one.
  - `tax_report_test.rs:306` (dated `realized_cumulative` equals undated `realized_pnl` for
    flat `SOLDIT`) and `fx_pricing_test.rs:113-169` (flat fixture asserting `realized_pnl`)
    must keep passing; the undated route is unchanged (D5), so the equality holds by
    construction.
  - `report_csv_test.rs:453 a_window_with_no_rows_is_a_header_and_nothing_else` has a
    fully-sold `QUIET` fixture and asserts `asset_totals[0].realized_cumulative != 0`. It must
    keep passing.
  - Verified as **not** breaking, so the implementer does not over-fix:
    `the_window_selects_the_sells_but_not_the_lots_behind_them`,
    `a_same_currency_asset_never_reports_a_rate_date`,
    `a_missing_fx_pair_is_a_422_that_names_the_pair_not_a_symbol`,
    `a_provider_outage_is_still_a_503_and_names_no_symbol`,
    `the_deadline_fails_closed_instead_of_returning_a_partial_report` (`:840`),
    `a_dated_fx_report_converts_to_base_currency_and_reports_the_rate_date_it_used` (`:570`),
    `market_value_is_converted_at_the_valuation_date_not_the_last_transaction_date`
    (`fx_pricing_test.rs:173`), `test_replay_at_prices_the_market_value_at_the_valuation_date`
    and `test_replay_at_agrees_with_calculate_lots_when_both_look_at_today`
    (`tax_engine.rs:496`, `:560`) — the last being the only equivalence pin between the two
    engine functions this change touches.
- **Frontend:** `npm run generate-types` then `npm run lint` and `npm test`, alongside the
  `api.d.ts` diff.
- All eleven backend gates from `AGENTS.md`. No migration, so no `.sqlx` regeneration and no
  `check_migrations.sh` change.

## 8. Risks

- **A position that is open but has no price still fails the report.** Correctly — an open
  position genuinely needs a mark. That is the delisted-security gap in §3, deliberately left
  in place rather than papered over with a zero.
- **A flat foreign-currency asset whose pair is stale at `window.to` still fails**, via the
  prefetch, even when the database could answer every leg. Pre-existing, unchanged by this
  change, and larger than it looks because it also refuses **open** positions — see §10.
- **Rows lose provenance cells for closed positions, and those columns now mean two things**
  (§6). Visible in the CSV, intended, and asserted in §7 rather than discovered in a tax
  document.
- **A flat asset runs `replay()` twice when its close fetch failed.** Bounded by transaction
  count; the second run answers rate lookups from persisted rows. Not measured, and not worth
  measuring: this is a personal-finance app, the report route is not a hot path, and the work
  is one indexed read per transaction.
- **`stats_engine` still silently values a delisted-but-open position at zero**, moving `twr`
  (D4). Unfixed by this change and larger in consequence than what this change fixes.

## 9. Landing order

One PR, two commits:

1. §5.1 inside `replay_at`, plus a `replay_at` unit test on a **foreign flat** fixture with
   transaction-date rates seeded and no fresh row at the valuation date — a same-currency
   fixture would pass before the change, since `fx_rate_date_used` is already `None` there.
2. §5.2 at the report call site, plus the same-currency regression test (with the
   `report.totals` assertion), the uniformity test, the FX test, the CSV assertion, the updated
   expectation in `a_window_end_on_a_non_trading_day_reports_the_close_it_used`, and §5.3's
   artifacts. This is where `No price for GTQ1` stops.

## 10. Follow-ups this document records and does not fix

Each of these was found while writing this spec. They are listed here so they survive its
archive; the `stats_engine` one also needs a `docs/roadmap/` entry (§5.3).

1. **`stats_engine` values a delisted-but-open position at zero on every day of the
   performance series**, silently moving `portfolio_values`, `daily_returns` and `twr`
   (`stats_engine.rs:192-209`). A wrong number, not a refusal — larger consequence than the
   bug this spec fixes. Needs a per-date question and a series-equality test.
2. **The pair prefetch refuses reports it could serve.** `analytics.rs:959-979` fails closed
   whenever the pair is not fresh at `window.to`, even when stored rows answer every
   transaction-date rate `replay()` needs. Affects open positions as well as flat ones.
3. **`calculate_lots` converts a price before it knows whether one is needed**
   (`tax_engine.rs:809-826`), so a closed foreign position with an unreachable spot rate 500s
   the whole undated route (`analytics.rs:197-209`). Needs a decision on what
   `AssetTaxSummary.current_price` means for a closed position (D5).
