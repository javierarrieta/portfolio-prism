# A closed position must not need a live price

- **Date:** 2026-12-01
- **Status:** Draft — specification complete, awaiting approval to implement.
- **Symptom:** a dated tax report refuses to produce, listing `No price for GTQ1`
  (`frontend/src/components/ReportControls.tsx:91`), for a holding sold years before the
  report window and with no open position in it.
- **Related:** `2026-12-01-pricing-identity-design.md` §15 traced this from that document's
  motivating example. This spec fixes it; that spec is separate work and is **not** a
  prerequisite — nothing here depends on ISIN resolution, a venue, a provider symbol, or a
  schema change.
- **Follow-ups:** §10. Three defects are recorded here and deliberately not fixed.
- **Implementation plan:** not yet written.
- **Review record:** `goldfish_review_report_closed-position.md` (repo root). It also holds the
  enumeration of existing tests verified as unaffected (§7).

Claims marked *measured* were run 2026-12-01 against the code at `a4af2e1` or the live row.
Everything else is a reading of the code at that commit, with the line cited. No performance
claim here is measured; §8 states the worst case in kind, not in numbers.

**Architecture:** §2 is the failure, §5 is the change list; the resulting flow is
`in_scope → pair prefetch → resolve_close → (on NoData) probe → shared tail`.
**Rejected alternatives:** the `*Rejected:*` blocks in §4.

## 1. Problem statement

A tax report is a document the user needs and cannot get. The report refuses because it
demands a market price for a position that has been closed for years, and **the price it
demands would not have changed a single figure on the report.** It asks a provider for a close,
and only afterwards discovers it had no open lot to spend it on.

## 2. The failure

The live case *measured*: one asset, bought and **sold on 2022-02-04**, on a listing Yahoo no
longer knows (the issuer was delisted in 2023 — `GTQ1`, ISIN `ES0143416115`). Asset currency
`EUR`, portfolio base currency `EUR`, both read from the live row.

The asset row never goes away — position is derived from transactions and `assets` has no
closed or active flag (`0001_init.sql:49-58`) — so the dated report iterates it: `in_scope`
matches any asset with a transaction at or before the window end (`analytics.rs:951`). It then
demands a close (`:985`, `resolve_close` at `:852`). The database read is a **narrow** window
(`window_start` computed at `:858`, passed to both reads at `:861` and `:871`), so cached
history from the years the security was live does not satisfy it. The provider is asked, has
never heard of the symbol, and `CloseFailure::NoData` becomes `missing.add_price` (`:988`) and
a refused report.

**The close is never used.** `replay_at` spends `current_price` on exactly two things —
`market_value` and `unrealized_gain_loss` — and only for lots with `qty > Decimal::ZERO`
(`tax_engine.rs:976-999`). `replay()`, which produces realized P&L, takes no price parameter
at all (`tax_engine.rs:639-647`). A flat position has no open lot, so the missing close could
not have changed anything. The step-by-step trace is independently recorded in the sibling
spec's §15; the two must be kept in agreement.

**Flatness is strategy-independent, and the design depends on this.** A sell consumes
`qty_to_sell.min(lot.qty)` (`tax_engine.rs:729`), so a lot's quantity is never driven negative
and `open_lots.is_empty()` is the same answer under FIFO, LIFO and HYBRID — the strategy only
reorders the eligible indices. The probe below runs under the caller's strategy; if flatness
could vary by strategy, the probe would answer a different question than the marking loop asks.

There is a second, quieter half of the same ordering error on the undated route, and it is
**out of scope** (D5, §10.3).

## 3. Goals and non-goals

**Goals.**

- **G1.** A report window in which a position is closed produces a document, whether or not a
  **close** is reachable — for a same-currency asset unless the probe itself hits a database
  error, and for a foreign-currency asset provided its FX pair answers at `window.to`
  (§8, §10.2).
- **G2.** On the tax-report path, the engine is the only thing that decides whether a position
  is open. Scoped deliberately: `stats_engine` keeps its own model (D4).
- **G3.** A closed position reports no pricing provenance rather than a provenance that priced
  nothing — and no user-visible figure is changed to zero to achieve it.

**Non-goals.**

- Delisted-security handling for positions that are genuinely **open**. A real gap, a separate
  product decision, and not this bug: this position was sold. **Concretely:** the same holding
  will still refuse a window ending before its sale date and produce one ending after it, and
  the message will not say the window is the variable. See D6 and §5.3.
- Asset identity, ISIN resolution, venues, provider symbols. Separate spec.
- The two places that guess an asset's currency from its ticker suffix (the CSV importer's
  literal `'USD'`, and the frontend's keystroke-based guess). Not implicated here: the live row
  is `EUR` in a `EUR` portfolio, so `fx_applied` is false (`analytics.rs:944`) and no rate is
  fetched for this asset at all — which is why the failure named `missing_prices` and not
  `missing_rates`.
- The undated route (D5, §10), `stats_engine`'s daily series (D4, §10), and the pair-prefetch
  over-refusal (D2, §10).

## 4. Decisions and rejected alternatives

Each decision names what it rejects. **Implements:** points at a §5 change. A decision whose
whole content is a **refusal to change** is marked **Refusal:** and names the change it removes.

### D1 — The engine decides openness; nothing else does

`replay_at` already returns `open_lots`, already filtered on `qty > Decimal::ZERO`
(`tax_engine.rs:976-999`). The report computes "is anything open" *after* it has asked the
provider, when the answer it wants is the very next thing it produces. So the openness question
is answered by the only code that defines it.

*Rejected: a scalar running-total predicate (BUY adds, SELL subtracts, SPLIT multiplies).*
It has no lot-eligibility rule, so a sell dated before its buy leaves the engine holding an
open lot while the total nets to zero — an existing fixture,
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
as today. **If the probe itself fails, the probe is inconclusive and today's payload is
preserved** (`missing.add_price` + `continue`, with a `WARN` line): an unreachable rate must
not silently re-classify a missing price into a missing rate, which is the exact confusion the
2026-11-30 release note exists to prevent. Nor may it swallow a database failure into a
non-retryable 422; the codebase's convention for a deliberately dropped pricing error is
`eprintln!("WARN: …")` (`analytics.rs:192`).

Behaviour changes only in the state that currently refuses. An open asset runs `replay()`
exactly once, as today; a flat asset runs it once too, because the tail consumes the probe's
result rather than re-running it.

*Rejected: a two-pass structure — probe with a zero price before resolving the close, for
every asset.* It restructured the working path to buy something the failure-driven shape gets
for free: it runs `replay()` twice for **every open asset in every report**, required
capturing and deferring the FX pair prefetch's `NoData`, and moved the per-transaction rate
calls outside the deadline guard at `analytics.rs:981`. Its only user-visible advantage was
uniform null provenance — and uniformity turns out to be a property of the flat branch (D3),
not of deciding flatness in advance.

*Rejected: making the pair prefetch's `NoData` conditional on openness too.* The prefetch
(`analytics.rs:959-979`) refuses a report whenever the pair is not fresh at `window.to`, even
when the database already holds every rate the legs need. That is wrong — but it is wrong for
**open** positions as well as flat ones, so fixing it is a second, larger defect (§10.2), not
a sub-task.

*Rejected: pulling `resolve_close` into the engine so the rule lives next to the lot logic.*
Rejected on layering grounds: `resolve_close` owns the API's fail-closed provenance taxonomy —
`CloseFailure`, `PriceSource`, and the `missing_*` caps that bound the error payload. Moving it
into `tax_engine` moves presentation policy into the engine layer.

**Implements:** §5.2.

### D3 — Provenance is nulled because the position is flat, not because the close failed

`price_date_used` and `price_source` become `Option` locals; **whenever the replay reports no
open lots they are set to `None`**, whether the close came from `Ok` or the position arrived
flat through the probe. The third provenance field, `fx_rate_date_used`, is null for a flat
asset because §5.1's early return skips the valuation-date rate block — that dependency is why
§5.1 and §5.2 are one PR. The row calls (`analytics.rs:1045-1061`) and the `AssetTotals`
literal (`:1070`) currently **wrap** these in `Some(…)`; each wrapper comes off, since the
locals are already `Option`. The row constructors already take `Option`
(`schemas.rs:569-571, 611-613, 633-635`).

*Rejected: nulling provenance only in the `NoData` branch.* That makes a **tax document's
contents depend on whether a provider happened to answer**. Two users holding the same closed
position — one with cached prices, one without — would get different CSVs, and the same user's
CSV would change when a cache expired. Provenance that varies with cache state is worse than
provenance that is absent.

*Rejected: a second `AssetTotals` constructor.* `AssetTotals::empty` (`schemas.rs:657-673`)
already produces the flat shape and differs only in `realized_in_window` and
`realized_cumulative`, but a constructor could not be written from `DatedReplay` alone:
`realized_in_window` is not in the replay — it is `sell_breakdowns` filtered by the call site's
`in_window` closure (`analytics.rs:1019-1021`), which needs `requested_from`.

*Rejected: reusing `AssetTotals::empty` for the flat row.* Its own doc comment
(`schemas.rs:655-656`) promises "an asset with **nothing dated at or before the window end**".
A closed-but-transacted asset is exactly what that comment excludes. `empty()` stays the
out-of-scope constructor (`analytics.rs:952-956`) and its comment stays true.

*Rejected: a `PriceSource::NotApplicable` sentinel.* It is a `ToSchema` enum, so a new variant
is a wire change forcing the same `openapi.json` / `api.d.ts` regeneration that nulling the
field already forces, to encode one state that `None` encodes for free.

**Implements:** §5.2, §5.3.

### D4 — `stats_engine`'s daily series is out of scope

`stats_engine.rs:191-208` back-fills every date in the window with a spot price, in a loop that
runs **before** the per-date series loop (which starts at `:245`). "Open at the window end" is
the wrong predicate there: a position bought before the window and sold inside it was open on
every day up to the sale, and skipping the fill would value those days at zero — moving
`portfolio_values`, `daily_returns` and `twr`. A change whose stated benefit is skipping a
provider call must not be able to move a figure on the performance series.

The same block is also **not merely a doomed call** — it silently values a delisted-but-open
position at zero today. That defect is §10.1 and gets a roadmap entry (§5.3). Nothing in §5
fixes it.

**Refusal:** the `stats_engine` provider-call cleanup, and consolidating its scalar quantity
model (`:216-262`, floor at `:255`) onto the engine.

**Implements:** §5.3 (the roadmap entry only).

### D5 — The undated route is out of scope

`calculate_lots` has the same ordering defect and a worse failure mode: it converts its price at
`Utc::now()`'s rate (`tax_engine.rs:809-824`) before it calls `replay()` (`:826`), so on the
undated route a rate failure for a closed position propagates and `undated_summary` maps any
engine error to `ReportError::internal` (`analytics.rs:197-210`, the `map_err` at `:210`) — a
whole-portfolio **500**. Different symptom, different route, foreign-currency only, and only
partially fixable, because `replay()` needs a rate at every transaction date. Specifying it
requires deciding what `AssetTaxSummary.current_price` means for a closed position — a
non-`Option` `Decimal` printed under a `Price` column on the **printable statement**
(`PortfolioStatement.tsx:80,91`) and in `PortfolioDetail.tsx:377`, whose three candidate
answers are respectively a 500, a wrong-currency figure, and a fabrication. That decision needs
its own page. Full statement: §10.3.

**Refusal:** any change to `calculate_lots`, `undated_summary`, or the undated route's
`get_price` at `analytics.rs:187`.

### D6 — The user-visible change is documented, including what still refuses

Six user-visible changes, reproduced verbatim in the release note (§5.3):

1. A report that refused now produces, **for windows ending on or after the sale**.
2. On the dated report — its JSON payload and its CSV rendering — a closed position's
   `price_date_used`, `price_source` and `fx_rate_date_used` are null. The undated route is
   untouched (D5); its payload type has no provenance field at all.
3. `AssetTotals`'s doc comment widens, and `fx_applied` gains one (§5.3), which regenerates two
   CI-diffed artifacts.
4. **The same symbol still refuses a window ending before its sale**, because there the position
   is open and genuinely needs a mark. The message will not say the window is the variable, so
   the fix can read as flaky.
5. A flat foreign asset whose FX pair is stale at `window.to` still refuses, via the pre-existing
   prefetch over-refusal (§10.2).
6. An asset whose only in-scope transaction is a SPLIT, or a zero-quantity transaction, now
   produces an `asset_totals` entry of zeros with no rows, where today it demands a close.
   Consistent — nothing is open — and new in the payload.

**Implements:** §5.3.

## 5. Changes

Two code changes and one artifact change. §5.2 depends on §5.1: the third provenance field's
nullity is delivered by §5.1's early return, which is why the two are one PR.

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

The shape matches the existing empty-window early return (`:925-932`), which likewise returns a
literal rather than the `fx_rate_date_used` binding declared at `:934`; that binding stays above
the moved `replay()` call and is unused on this path. `DatedReplay.current_price_base` is a
non-`Option` `Decimal` read only by this function's lot arithmetic and two unit tests (`:465`,
`:526`), so the flat case's zero is not a wire value; the flat case is decided from
`open_lots.is_empty()`, never from this field.

**§5.1 and §5.2 gate on two expressions of one condition** — here `buy_lots.iter().any(… > 0)`,
there `replay.open_lots.is_empty()` (produced by the filter at `:976-977`). They agree today.
If anyone later narrows the `open_lots` filter, they diverge and a flat asset can report a rate
date; §9 commit 1's test, asserting `fx_rate_date_used == None`, is the pin against that.

This is what makes a caller-supplied zero harmless. It also means a flat asset never fetches a
**valuation-date** rate — worth noting at the engine level, though at the report route the pair
prefetch already refused such an asset first, so no route-level provider call is saved while
§10.2 stands.

**One consequence:** for a foreign **open** position, a transaction-date rate error now surfaces
before the valuation-date one. Only which failure is reached first differs.

### 5.2 The report asks whether anything was open before it refuses

At `analytics.rs:984-993`, the `match` that initialises the pricing locals becomes:

```rust
let mut (price_date_used, price_source, replay) =
    match resolve_close(/* unchanged args */).await {
        Ok((c, d, s)) => {
            // Today's `match` on replay_at's result (analytics.rs:995-1017), verbatim,
            // with its Ok arm extended to build the tuple. Its three error branches
            // (sqlx::Error -> 500, PricingError::ProviderUnavailable -> 503, anything
            // else -> missing.add_rate + continue) are load-bearing and must not be
            // replaced by `?`: there is no `From<anyhow::Error> for ReportError`, and a
            // catch-all conversion would turn a missing rate into a whole-report 500.
            let replay = match TaxLotEngine::replay_at(
                txs, window.to, window.to, c, &asset.currency, &portfolio.base_currency,
                currency_service, strategy, threshold_days, pool,
            ).await {
                Ok(replay) => replay,
                Err(e) => { /* the three branches at :1002-1016, unchanged */ }
            };
            (Some(d), Some(s), replay)
        }
        Err(CloseFailure::NoData) => {
            if expired() { return Err(ReportError::deadline()); }
            // Probe: is anything open? No price is needed to answer.
            match TaxLotEngine::replay_at(
                txs, window.to, window.to, Decimal::ZERO, &asset.currency,
                &portfolio.base_currency, currency_service, strategy, threshold_days, pool,
            ).await {
                Ok(probe) if !probe.open_lots.is_empty() => { missing.add_price(&asset.symbol); continue; }
                Ok(probe) => (None, None, probe),                 // flat: the tail consumes it
                Err(e) => {
                    eprintln!("WARN: open-lot probe failed for {}: {}", asset.symbol, e);
                    missing.add_price(&asset.symbol); continue;   // inconclusive: today's answer
                }
            }
        }
        Err(CloseFailure::Provider(_)) => return Err(/* 503, as today */),
        Err(CloseFailure::Database(_)) => return Err(/* 500, as today */),
    };

// Uniformity (D3). fx_rate_date_used is already None here for a flat asset, by §5.1.
if replay.open_lots.is_empty() { price_date_used = None; price_source = None; }
```

Types: `price_date_used: Option<NaiveDate>`, `price_source: Option<PriceSource>` (`Copy`,
`schemas.rs:349`), `replay: DatedReplay`. There is no `close` local: each arm consumes its own
value inside its own `replay_at` call, and **no asset runs `replay()` twice** because the tail
reads `replay` rather than calling again. The tail's other change is mechanical — the `Some(…)`
wrappers at `:1045-1061` and `:1070` come off.

**The per-asset tail runs exactly once** for every asset that is not skipped: the row pushes, the
five `totals.*` accumulations (`analytics.rs:1064-1068`) and the `asset_totals.push` (`:1070`).
Existing `continue` statements at `:956`, `:973`, `:1015` and `:1039` are untouched. The
`NoData` arm goes from one `continue` to two — one per exit — which is the same statement the
arm already contains.

**Deadline.** No `expired()` check is removed; the guards at `:960-962` and `:981-983` stay. One
is added immediately before the probe, so the probe never starts work the deadline would have
cancelled. What remains is the probe's own sweep after the last pre-existing check: in the
fresh-but-short stored-pair state, `build_tax_report`'s doc comment (`analytics.rs:881-898`)
records that per-transaction `get_rate` calls fall through to the provider. Bounded by
transaction count, on a path that already refuses.

### 5.3 Artifacts this change forces

Release notes are `docs/release-notes/YYYY-MM-DD-slug.md` (four exist); roadmap entries are
`docs/roadmap/<slug>.md` (three). Shipped notes are historical records: **supersede them with a
marker line rather than rewriting their bodies.** The marker, placed as the first line after the
title, is exactly:

> **Superseded 2026-12-01:** the behaviour described here changed in
> `docs/release-notes/2026-12-01-closed-positions-need-no-price.md`.

- **New: `docs/release-notes/2026-12-01-closed-positions-need-no-price.md`** — states D6's six
  changes, including what still refuses (items 4 and 5) so the fix does not read as flaky.
- **Supersede marker on `docs/release-notes/2026-11-30-provider-404-is-no-data.md`.** Its advice
  — "give the asset a ticker the provider resolves, or record a price for it, and the report is
  produced" — is now obsolete for closed positions.
- **Supersede marker on `docs/release-notes/2026-11-09-tax-report.md`.** It states as standing
  behaviour that "each row says where its price came from… `price_date_used` is the date of the
  close that actually priced the asset". Null provenance for closed positions falsifies that.
- **New: `docs/roadmap/delisted-open-position-valuation.md`** — §10.1, the most consequential
  finding in this document.
- **Supersede marker on `docs/roadmap/pricing-identity.md`**, which frames this refusal as the
  identity problem; §15 of the sibling spec established it is not.
- **Amend `ReportControls.tsx:114-115`.** The sentence tells the user, for any `missing_prices`
  422, "Changing the dates or the strategy will not produce it." After this change, moving the
  window past the sale *does*. Delete `"the dates or"`, leaving "Changing the strategy will not
  produce it" — true before and after. No existing frontend test pins that sentence
  (`ReportControls.test.tsx` asserts only the symbol-list and `EUR→USD` fragments), so §7 owes
  one new assertion that the amended line renders.
- **Replace the `AssetTotals` doc comment verbatim** (`schemas.rs:427-428`, reproduced at
  `openapi.json:1635` and `api.d.ts:249-250`). Current: *"The close that priced this asset, and
  the date it actually came from. Null when the asset has no transaction at or before the window
  end, so no close was needed."* Replacement: *"The close that priced this asset, and the date it
  actually came from. Null when no close was needed — either the asset has no transaction at or
  before the window end, or it has no open position there."*
- **Add a doc comment to `fx_applied`** (`schemas.rs:432`, currently undocumented). A flat
  foreign asset now reports `fx_applied: true` with `fx_rate_date_used: null`, and the test
  suite's own comment calls that pairing "the cell that lies"
  (`tax_report_test.rs:580-582`). The pairing is defensible — the realized figures really are
  converted, at transaction-date rates — but the reading must be written down: *"The asset's
  currency differs from the portfolio base, so its realized figures are converted. Not an
  assertion that a valuation-date rate was used; see `fx_rate_date_used`."*
- **Regenerate both artifacts:** `cargo run --bin backend_rust -- --print-openapi >
  ../docs/openapi/openapi.json` (from `backend_rust/`, CI-diffed at `ci.yml:240`) and
  `npm run generate-types` (CI-diffed at `ci.yml:351`).

## 6. What the report shows

A flat asset's `AssetTotals` carries its realized figures, `market_value` 0,
`unrealized_at_end` 0, `cost_basis` 0 (it sums over open lots), and all three provenance
fields — `price_date_used`, `fx_rate_date_used`, `price_source` — null, with `fx_applied`
unchanged (see its new doc comment, §5.3). This holds whether or not a close was reachable: a
position closed last week with a fresh cached close reports the same nulls as one closed in
2022, and the close it resolved is discarded because nothing was priced with it.

**The provenance fields now mean two things** in the JSON `asset_totals` payload: "no
transaction in scope" and "no open position at the window end". They are distinguishable by
inference — a null `price_source` alongside **non-zero** `realized_cumulative` means no close
was needed — and a sentinel variant was rejected (D3). Note which field carries the signal:
`realized_in_window` is `0` for a position whose sells fall outside the window, which is the
live case. In the **CSV** the two states are not confused at all: an out-of-scope asset emits no
row (`analytics.rs:952-956`), so row presence distinguishes them.

An asset whose only in-scope transaction is a SPLIT, or a zero-quantity transaction, now takes
the flat branch (D6 item 6).

The dated-report frontend needs no change beyond the copy edit in §5.3: a null close renders as
`—` at `ReportControls.tsx:218`, and no component renders `AssetTotals` as a table
(`ReportAssetTotals` appears only in `frontend/src/types.ts:185-200` and `:250`).
`agent/tools.rs:530` returns `build_tax_report`'s payload verbatim to the MCP tool, so the new
success case and the null provenance land there too — any MCP consumer branching on the 422
sees a 200 instead.

**Do not fabricate a zero close.** A row that says "priced at 0.00 from the database" is a lie;
a row that says "no close needed" is the truth.

## 7. Verification

- **The regression test for this bug.** A **same-currency** asset (as the live case is) with a
  buy and a sell, against the default offline mock, which 404s every symbol
  (`tests/common/mod.rs:105-107`, `build_rocket`; `src/test_provider.rs:69-73` maps 404 to
  `NoData`). Assert the report **succeeds**, carries the realized figure, and reports
  `price_source: null`. **Also assert `report.totals.realized_in_window` and
  `realized_cumulative`** — the asset-level assertion alone would pass while the rollup silently
  dropped the figure. New test in `tests/tax_report_test.rs`.
- **The uniformity case: extend an existing test, do not add one.**
  `a_window_end_on_a_non_trading_day_reports_the_close_it_used` (`tests/tax_report_test.rs:459-486`)
  is already a flat asset with a reachable close: its `SOLDIT` has prices seeded through
  `2024-06-28` and asserts `price_date_used` (`:480`) and `price_source == "database"` (`:481`)
  on every `asset_totals` entry and `price_date_used` on every row (`:483-485`). Under D3 those
  become null, and the still-open asset keeps `price_date_used == "2024-06-28"`. The test's
  purpose — that a non-trading day reports the close it used — survives for the asset that still
  has one. A second test would assert the same thing twice.
- **The inconclusive-probe test.** A **foreign-currency, still-open** asset whose close is
  unreachable, with the FX pair seeded **fresh at `window.to` but with no pair row within
  `PRICE_WINDOW_FRESH_DAYS` of any transaction date**. Both halves are required: without the
  pair the prefetch (`analytics.rs:959-979`) refuses first and the payload is `missing_rates`,
  not `missing_prices`; with the pair fresh at the transaction dates the probe **succeeds** and
  the ordinary open-asset branch answers, leaving the inconclusive arm untested. In this state
  the probe's per-transaction `get_rate` misses the database, falls to the 404 mock, and returns
  `no_rate_error`. Assert `missing_prices` names the symbol and `missing_rates` is empty — which
  fails if the arm is written as `missing.add_rate`, the confusion D2 exists to prevent.
- **The FX case.** A foreign-currency asset, flat at the window end, reusing `fx_fixture`
  (`tax_report_test.rs:547`) made flat — it already seeds every date the probe needs, and
  seeding only near `window.to` would produce `missing_rates` instead of a 200. The window's
  `from` must be at or before the sell date, or the CSV bullet below has no sell rows. Assert
  success and `fx_rate_date_used: null`. Note what this does *not* test: it cannot test "the
  valuation-date rate is unreachable while the legs' rates are available", because the prefetch
  and `get_rate`'s database path (`rate_from_db`, `currency_service.rs:564`, freshness at `:595`)
  both require a stored row near the date asked about, so that state is not constructible at the
  route.
- **The CSV assertion.** The **FX** flat asset above through `report_csv.rs`: the
  `price_date_used`, `price_source` and `fx_rate_date_used` cells are empty for its sell rows
  (`report_csv.rs:35` headers, `:139-141` rendering). It must be the FX fixture: for a
  same-currency asset `fx_rate_date_used` is already `None` today, so the third cell proves
  nothing.
- **The invariant guard against over-skipping.** The dangerous regression is an **open** position
  classified flat and silently valued at zero. That guard already exists:
  `an_unpriceable_symbol_is_a_422_that_names_the_symbol` (`tax_report_test.rs:864`) uses a
  buy-only, still-open `GTQ1` fixture and asserts the 422. It must keep passing unchanged.
- **The SPLIT-only case.** An asset whose only in-scope transaction is a SPLIT: assert an
  `asset_totals` entry of zeros with no rows and no refusal (D6 item 6).
- **Existing tests that change:** only the uniformity case above. No other existing expectation
  changes; the enumeration of what was checked and found unaffected is in the review record.
- **Frontend:** the amended `ReportControls` line, with an assertion that it renders; then
  `npm run generate-types`, `npm run lint`, `npm test`, alongside the `api.d.ts` diff.
- All eleven backend gates from `AGENTS.md`. No migration, so no `.sqlx` regeneration and no
  `check_migrations.sh` change.

## 8. Risks

- **A position that is open but has no price still fails the report** — including a window
  ending *before* a sale, for the same holding that now works after it (D6 item 4). Correctly:
  an open position genuinely needs a mark. That is the delisted-security gap in §3, left in
  place rather than papered over with a zero. Mitigation: D6's release note says so explicitly.
- **A flat foreign-currency asset whose pair is stale at `window.to` still fails**, via the
  prefetch, even when the database could answer every leg. Pre-existing, unchanged, and larger
  than it looks because it also refuses **open** positions — §10.2.
- **An open foreign asset with an unreachable close now pays a full per-transaction rate sweep
  before being refused**, where today it was refused before any rate work. In the fresh-but-short
  state each of those calls is an HTTP round-trip with `fetch_with_retry` retries, not an
  indexed read, so the exposure is provider quota as well as latency. Bounded by transaction
  count, on a path that already refuses; the probe cannot answer its question more cheaply
  without D1's rejected predicate.
- **Provenance fields now mean two things** in `asset_totals` (§6). Intended, asserted in §7, and
  disclosed in the release note rather than discovered in a tax document.
- **`fx_applied: true` with `fx_rate_date_used: null` is a new pairing** on a flat foreign asset,
  and the test suite's own comment calls that shape a lie (`tax_report_test.rs:580-582`). It is
  defensible only because `fx_applied` describes the realized conversion, not the mark — which is
  why §5.3 requires the doc comment rather than leaving the reading implicit.
- **`stats_engine` still silently values a delisted-but-open position at zero**, moving `twr`
  (§10.1). Unfixed, and larger in consequence than what this change fixes. Mitigation: §5.3's
  roadmap entry so it outlives this document.

## 9. Landing order

One PR, two commits; **each commit must pass all eleven gates on its own.**

1. §5.1 inside `replay_at`, plus a `replay_at` unit test in the existing `mod tests` in
   `tax_engine.rs`, on a **foreign flat** fixture — pair rows at the transaction dates, none near
   the valuation date — asserting `Ok`, `open_lots.is_empty()`, `current_price_base == ZERO` and
   `fx_rate_date_used == None`. The existing `priced_pool()` helper does not produce this shape;
   seed the pair rows inline. A same-currency fixture would pass before the change, since
   `fx_rate_date_used` is already `None` there. The fixture does reach the mock provider, which
   404s rather than refusing the connection — that is what keeps it inside the no-network rule.
   Commit 1 alone breaks no existing route test.
2. §5.2 at the report call site, plus §7's regression test (with the `report.totals` assertion),
   the inconclusive-probe test, the FX test, the CSV assertion, the SPLIT-only case, the amended
   expectation in `a_window_end_on_a_non_trading_day_reports_the_close_it_used`, the
   `ReportControls` copy edit and its assertion, and §5.3's artifacts. This is where
   `No price for GTQ1` stops.

## 10. Deployment, rollback, and confirmation

- **Deploy.** One PR, squash-merged; no migration, no configuration, no ordering constraint with
  any other service. The regenerated `openapi.json` and `api.d.ts` ship in the same commit as the
  code that changes them.
- **Rollback.** Revert the merge commit. Three fields revert to non-null-only, the two supersede
  markers and the two new documents revert with it, and the `ReportControls` sentence reverts to
  its current wording. Nothing persists a state that a revert cannot undo.
- **Post-deploy confirmation.** Re-run the report that motivated this change against the live
  portfolio on titan — the 2022-and-later window containing the `GTQ1` position — and attach the
  produced CSV to the PR or the merge record. G1 is not satisfied until that file exists; no
  number on it should differ from the same report run before the change, because the position
  contributes realized figures only.

## 11. Follow-ups this document records and does not fix

Each was found while writing this spec. They are listed here so they survive its archive; item 1
also gets a `docs/roadmap/` entry (§5.3).

1. **`stats_engine` values a delisted-but-open position at zero on every day of the performance
   series**, silently moving `portfolio_values`, `daily_returns` and `twr`
   (`stats_engine.rs:191-208`). A wrong number, not a refusal — larger consequence than the bug
   this spec fixes. Needs a per-date question and a series-equality test.
2. **The pair prefetch refuses reports it could serve.** `analytics.rs:959-979` fails closed
   whenever the pair is not fresh at `window.to`, even when stored rows answer every
   transaction-date rate `replay()` needs. Affects open positions as well as flat ones.
3. **`calculate_lots` converts a price before it knows whether one is needed**
   (`tax_engine.rs:809-826`), so a closed foreign position with an unreachable spot rate 500s
   the whole undated route (`analytics.rs:197-210`). Needs a decision on what
   `AssetTaxSummary.current_price` means for a closed position (D5).
