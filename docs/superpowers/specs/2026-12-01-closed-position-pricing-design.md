# A closed position must not need a live price

- **Date:** 2026-12-01
- **Status:** Spec under Goldfish review, round 4 repairs applied. Not approved for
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
claim here is measured, and none needs to be (§8).

**Proposed architecture:** §2 describes the failure, §5 is the change list; the resulting flow
is `in_scope → pair prefetch → resolve_close → (on NoData) probe → shared tail`.
**Alternatives considered:** the `*Rejected:*` blocks in §4.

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

**Flatness is strategy-independent, and the design depends on this.** A sell consumes
`qty_to_sell.min(lot.qty)` (`tax_engine.rs:729`), so a lot's quantity is never driven
negative and `open_lots.is_empty()` is the same answer under FIFO, LIFO and HYBRID. The probe
below runs under the caller's strategy; if flatness could vary by strategy, the probe would
answer a different question than the marking loop asks.

There is a second, quieter half to the same ordering error, and it is **out of scope** (D5):
`calculate_lots` converts its price at `Utc::now()`'s rate (`tax_engine.rs:809-824`) before
it calls `replay()` (`:826`), so on the undated route a rate failure for a closed position
propagates and `undated_summary` maps any engine error to `ReportError::internal`
(`analytics.rs:197-210`, the `map_err` at `:210`) — a whole-portfolio **500**. Different
symptom, different route, foreign-currency only, and only partially fixable. §10 files it.

## 3. Goals and non-goals

**Goals.**

- **G1.** A report window in which a position is closed produces a document, whether or not a
  **close** is reachable — for a same-currency asset unconditionally, and for a
  foreign-currency asset provided its FX pair answers at `window.to` (§8, §10.2).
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
- The two divergent currency suffix tables. Not implicated: the live row is `EUR` in a `EUR`
  portfolio, so `fx_applied` is false (`analytics.rs:944`) and no rate is fetched for this
  asset at all — which is why the failure named `missing_prices` and not `missing_rates`.
- The undated route (D5, §10), `stats_engine`'s daily series (D4, §10), and the pair-prefetch
  over-refusal (D2, §10).

## 4. Decisions

Each decision names what it rejects. **Implements:** points at a §5 change. A decision whose
whole content is a **refusal to change** implements nothing by construction; it is marked
**Refusal:** and names the change it removes, so the absence of a pointer is a stated fact
rather than a broken reference.

### D1 — The engine decides openness; nothing else does

`replay_at` already returns `open_lots`, already filtered on `qty > Decimal::ZERO`
(`tax_engine.rs:976-999`). The report computes "is anything open" *after* it has asked the
provider, when the answer it wants is the very next thing it produces. So the openness
question is answered by the only code that defines it.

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
preserved** (`missing.add_price` + `continue`): an unreachable rate must not silently
re-classify a missing price into a missing rate, which is the exact confusion the
2026-11-30 release note exists to prevent.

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
a sub-task. Manufacturing that state in a test and then fixing it here would grow a branch to
satisfy a fixture.

*Rejected: pulling `resolve_close` into the engine so the rule lives next to the lot logic.*
The sibling spec preferred this shape. Rejected on layering grounds it did not weigh:
`resolve_close` owns the API's fail-closed provenance taxonomy — `CloseFailure`, `PriceSource`,
and the `missing_*` caps that bound the error payload. Moving it into `tax_engine` moves
presentation policy into the engine layer.

**Implements:** §5.2.

### D3 — Provenance is nulled because the position is flat, not because the close failed

`price_date_used` and `price_source` become `Option` locals; **whenever the replay reports no
open lots they are set to `None`**, whether the close came from `Ok` or the position arrived
flat through the probe. The existing `AssetTotals { … }` literal (`analytics.rs:1070`) and the
existing row calls (`:1045-1061`) pass them through; the row constructors already take `Option`
(`schemas.rs:569-571, 611-613, 633-635`).

*Rejected: nulling provenance only in the `NoData` branch.* That was this document's shape for
one round, and it makes a **tax document's contents depend on whether a provider happened to
answer**. Two users holding the same closed position — one with cached prices, one without —
would get different CSVs, and the same user's CSV would change when a cache expired. Provenance
that varies with cache state is worse than provenance that is absent.

*Rejected: a second `AssetTotals` constructor.* `AssetTotals::empty` (`schemas.rs:657-673`)
already produces the flat shape and differs only in `realized_in_window` and
`realized_cumulative`, but a constructor could not be written from `DatedReplay` alone:
`realized_in_window` is not in the replay — it is `sell_breakdowns` filtered by the call
site's `in_window` closure (`analytics.rs:1019-1021`), which needs `requested_from`.

*Rejected: reusing `AssetTotals::empty` for the flat row.* Its own doc comment
(`schemas.rs:655-656`) promises "an asset with **nothing dated at or before the window end**".
A closed-but-transacted asset is exactly what that comment excludes. `empty()` stays the
out-of-scope constructor (`analytics.rs:952-956`) and its comment stays true — and must
**not** be reworded to match the new `price_date_used` comment.

*Rejected: a `PriceSource::NotApplicable` sentinel.* It is a `ToSchema` enum, so a new variant
is a wire change forcing the same `openapi.json` / `api.d.ts` regeneration that nulling the
field already forces, to encode one state that `None` encodes for free.

**Implements:** §5.2.

### D4 — `stats_engine`'s daily series is out of scope

`stats_engine.rs:191-208` back-fills every date in the window with a spot price, in a loop
that runs **before** the per-date series loop (which starts at `:245`). "Open at the window
end" is the wrong predicate there: a position bought before the window and sold inside it was
open on every day up to the sale, and skipping the fill would value those days at zero —
moving `portfolio_values`, `daily_returns` and `twr`. A change whose stated benefit is skipping
a provider call must not be able to move a figure on the performance series.

**Recorded, deferred to §10.1 and to a roadmap entry (§5.3):** the same block is not merely a
doomed call. When `get_price` fails it yields `Decimal::ZERO` and the fallback inserts nothing,
so a delisted-but-**open** position is already valued at zero on every day of the performance
series, silently moving `twr`. A wrong number, not a refusal — larger consequence than the bug
this spec fixes, and it needs its own change with a per-date question and a series-equality
test. Nothing in §5 fixes it.

**Refusal:** the `stats_engine` provider-call cleanup, and consolidating its scalar quantity
model (`:216-262`, floor at `:255`) onto the engine.

**Implements:** §5.3 (the roadmap entry only).

### D5 — The undated route is out of scope

`calculate_lots` has the same ordering defect (§2, final paragraph) and a worse failure mode,
and is not fixed here. It is a different symptom (a whole-portfolio 500, not a `missing_prices`
refusal), on a different route, reachable only for **foreign-currency** assets — the reported
case is `EUR`/`EUR` and never touches it — and only partially fixable, because `replay()` needs
a rate at every transaction date. Specifying it requires deciding what
`AssetTaxSummary.current_price` means for a closed position: a non-`Option` `Decimal` printed
under a `Price` column on the **printable statement** (`PortfolioStatement.tsx:80,91`) and in
`PortfolioDetail.tsx:377`, whose three candidate answers — converted, unconverted, or zero —
are respectively a 500, a wrong-currency figure, and a fabrication. That decision needs its own
page, not a field table inside this one.

**Refusal:** any change to `calculate_lots`, `undated_summary`, or the undated route's
`get_price` at `analytics.rs:187`.

### D6 — The user-visible change is documented, including what still refuses

Five user-visible changes:

1. A report that refused now produces, **for windows ending on or after the sale**.
2. A closed position's `price_date_used`, `price_source` and `fx_rate_date_used` are null, on
   both routes' payloads and in the CSV.
3. The `AssetTotals` doc comment widens, which regenerates two CI-diffed artifacts.
4. **The same symbol still refuses a window ending before its sale**, because there the
   position is open and genuinely needs a mark. The message will not say the window is the
   variable, so the fix can read as flaky.
5. A flat foreign asset whose FX pair is stale at `window.to` still refuses, via the pre-existing
   prefetch over-refusal (§10.2).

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

`let mut fx_rate_date_used = None;` (`tax_engine.rs:934`) stays where it is, above the moved
`replay()` call. The shape matches the existing empty-window early return (`:925-932`).
`DatedReplay.current_price_base` is a non-`Option` `Decimal` read only by this function's lot
arithmetic and two unit tests (`:465`, `:526`), so the flat case's zero is not a wire value;
the flat case is decided from `open_lots.is_empty()`, never from this field.

This is what makes a caller-supplied zero harmless. It also means a flat asset never fetches a
**valuation-date** rate — worth noting at the engine level, though at the report route the pair
prefetch already refused such an asset first, so no route-level provider call is saved while
§10.2 stands.

**One consequence:** for a foreign **open** position, a transaction-date rate error now
surfaces before the valuation-date one. Both end in the same `missing.add_rate(pair)` call and
`MissingItems::add_rate` dedupes per pair (`analytics.rs:564-568`), so the 422 payload is
unchanged; only which failure is reached first differs.

### 5.2 The report asks whether anything was open before it refuses

At `analytics.rs:984-993`, the `match` that initialises the pricing locals becomes:

```rust
let (close, price_date_used, price_source, replay) = match resolve_close(/* … */).await {
    Ok((c, d, s)) => {
        let replay = TaxLotEngine::replay_at(txs, window.to, window.to, c, /* … */).await?;
        (Some(c), Some(d), Some(s), replay)
    }
    Err(CloseFailure::NoData) => {
        // Probe: is anything open? No price is needed to answer.
        match TaxLotEngine::replay_at(txs, window.to, window.to, Decimal::ZERO, /* … */).await {
            Ok(probe) if !probe.open_lots.is_empty() => { missing.add_price(&asset.symbol); continue; }
            Ok(probe) => (None, None, None, probe),          // flat: the tail consumes the probe
            Err(_) => { missing.add_price(&asset.symbol); continue; }  // inconclusive: today's answer
        }
    }
    Err(CloseFailure::Provider(_)) => return Err(/* 503, as today */),
    Err(CloseFailure::Database(_)) => return Err(/* 500, as today */),
};
```

Types: `close: Option<Decimal>`, `price_date_used: Option<NaiveDate>`,
`price_source: Option<PriceSource>` (`PriceSource` is `Copy`, `schemas.rs:349`), `replay:
DatedReplay`. The tail passes `close.unwrap_or(Decimal::ZERO)` where it currently passes
`close`, and reads `replay` — the probe's value in the flat case, so **no asset runs `replay()`
twice**.

**Uniformity (D3).** After the match, before the row pushes and the `AssetTotals` literal:
`if replay.open_lots.is_empty() { price_date_used = None; price_source = None; }`. This is what
makes §6 true for a flat asset whose close *was* reachable, and it costs no extra `replay()`
and no provider call.

**The per-asset tail runs exactly once** for every asset that is not skipped: the row pushes,
the five `totals.*` accumulations (`analytics.rs:1064-1068`) and the `asset_totals.push`
(`:1070`). Existing `continue` statements at `:956`, `:973`, `:1015` and `:1039` are untouched;
the two `continue`s in the new `NoData` arm are the statement that arm already contains today
(`:988-989`), used on both of its exits, so no new `continue` is added to the loop. The
`replay_at` error arm at `:1002-1016` (`sqlx::Error` → 500, `PricingError::ProviderUnavailable`
→ 503, anything else → `missing.add_rate` + `continue`) stays as written for the `Ok`-path
call; the probe deliberately does **not** share it, because an inconclusive probe must not
turn a missing price into a missing rate.

**Deadline.** No `expired()` check is added or removed; the guards stay at `:960-962` and
`:981-983`. The probe does add post-last-check work where the `NoData` path previously made
none — a full `replay()`'s worth of per-transaction `get_rate` calls — and in the
fresh-but-short stored-pair state, `build_tax_report`'s own doc comment (`analytics.rs:881-897`)
records that those calls fall through to the provider after the last check. Bounded by
transaction count, on a path that already refuses.

### 5.3 Artifacts this change forces

Release notes are `docs/release-notes/YYYY-MM-DD-slug.md` (four exist) and roadmap entries are
`docs/roadmap/<slug>.md` (three). Shipped notes are historical records: **supersede them with a
one-line marker rather than rewriting their bodies.**

- **New: `docs/release-notes/2026-12-01-closed-positions-need-no-price.md`** — states D6's five
  changes, including what still refuses (items 4 and 5) so the fix does not read as flaky.
- **Supersede marker on `docs/release-notes/2026-11-30-provider-404-is-no-data.md`.** Its
  advice — "give the asset a ticker the provider resolves, or record a price for it, and the
  report is produced" — is now obsolete for closed positions. Body stays intact.
- **Supersede marker on `docs/release-notes/2026-11-09-tax-report.md`.** It states as standing
  behaviour that "each row says where its price came from… `price_date_used` is the date of the
  close that actually priced the asset". Null provenance for closed positions falsifies that.
- **New: `docs/roadmap/delisted-open-position-valuation.md`** — D4's `stats_engine` defect, the
  most consequential finding in this document, referenced from D4 and §10.1.
- **Supersede marker on `docs/roadmap/pricing-identity.md`**, which frames this refusal as the
  identity problem; §15 of the sibling spec established it is not.
- **Decide and record: `ReportControls.tsx:114-115`.** It tells the user, for any
  `missing_prices` 422, "Changing the dates or the strategy will not produce it." After this
  change, moving the window past the sale *does* produce it. Either amend the copy or record
  the decision to leave it; leaving it silently makes the UI contradict D6 item 4.
- **Replace the `AssetTotals` doc comment verbatim** (`schemas.rs:427-428`, reproduced at
  `openapi.json:1635` and `api.d.ts:249-250`). Current text: *"The close that priced this
  asset, and the date it actually came from. Null when the asset has no transaction at or before
  the window end, so no close was needed."* Replacement: *"The close that priced this asset, and
  the date it actually came from. Null when no close was needed — either the asset has no
  transaction at or before the window end, or it has no open position there."* Then regenerate
  `docs/openapi/openapi.json` and `frontend/src/types/api.d.ts`.

## 6. What the report shows

A flat asset's `AssetTotals` carries its realized figures, `market_value` 0,
`unrealized_at_end` 0, `cost_basis` 0 (it sums over open lots), and all three provenance
fields — `price_date_used`, `fx_rate_date_used`, `price_source` — null. This holds whether or
not a close was reachable: a position closed last week with a fresh cached close reports the
same nulls as one closed in 2022, and the close it resolved is discarded because nothing was
priced with it.

**The provenance fields now mean two things** in the JSON `asset_totals` payload: "no
transaction in scope" and "no open position at the window end". They are distinguishable by
inference — null `price_source` alongside non-null `realized_pnl` means no close was needed —
and a sentinel variant was rejected (D3). In the **CSV** the two states are not confused at all:
an out-of-scope asset emits no row (`analytics.rs:952-956`), so row presence distinguishes them
and only the second state appears as a row with empty provenance cells.

An asset whose only in-scope transaction is a SPLIT, or a zero-quantity transaction, now takes
the flat branch: an `asset_totals` entry of zeros with no rows, where today it demands a close.
That is consistent — nothing is open — and is noted because it is a new shape in the payload.

The dated-report frontend needs no change: a null close renders as `—` at
`ReportControls.tsx:218`, and no component renders `AssetTotals` as a table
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
  `realized_cumulative`** — the asset-level assertion alone would pass while the rollup
  silently dropped the figure. New test in `tests/tax_report_test.rs`.
- **The uniformity test.** A flat asset whose close **is** reachable (seed daily prices through
  `window.to`). Assert success and `price_source: null` — the resolved close is discarded. This
  is what distinguishes D2/D3 from "stop failing on missing prices", and it is the same
  assertion `a_window_end_on_a_non_trading_day_reports_the_close_it_used` will now make for
  `SOLDIT`; if a second test is not wanted, extend that one and say so here.
- **The inconclusive-probe test.** A **foreign-currency, still-open** asset whose close is
  unreachable. Today it yields `missing_prices: [symbol]` with no rate work. Assert it still
  does — `missing_prices` names the symbol and `missing_rates` is empty — which pins D2's rule
  that a failed probe preserves today's payload rather than re-classifying the refusal.
- **The invariant guard against over-skipping.** The dangerous regression is an **open**
  position classified flat and silently valued at zero. That guard already exists:
  `an_unpriceable_symbol_is_a_422_that_names_the_symbol` (`tax_report_test.rs:864`) uses a
  buy-only, still-open `GTQ1` fixture and asserts the 422. It must keep passing unchanged.
- **The FX case.** A foreign-currency asset, flat at the window end, with the pair seeded
  **fresh at `window.to`** so the prefetch succeeds. Assert success and
  `fx_rate_date_used: null`. Note what this does *not* test: it cannot test "the valuation-date
  rate is unreachable while the legs' rates are available", because the prefetch and
  `get_rate`'s database path (`rate_from_db`, `currency_service.rs:564`, freshness at `:595`)
  both require a stored row near the date they are asked about, so that state is not
  constructible at the route. A flat foreign asset whose pair is stale at `window.to` still
  fails, via the prefetch — the pre-existing over-refusal in §10.2.
- **The CSV assertion.** The **FX** flat asset above through `report_csv.rs`: the
  `price_date_used`, `price_source` and `fx_rate_date_used` cells are empty for its sell rows
  (`report_csv.rs:35` headers, `:139-141` rendering). It must be the FX fixture: for a
  same-currency asset `fx_rate_date_used` is already `None` today, so the third cell would prove
  nothing.
- **Existing tests that change.**
  - `a_window_end_on_a_non_trading_day_reports_the_close_it_used`
    (`tests/tax_report_test.rs:459-486`) asserts `price_date_used` (`:480`) **and**
    `price_source == "database"` (`:481`) for every `asset_totals` entry, and `price_date_used`
    on every row (`:483-485`). Its `SOLDIT` is flat **and** its close is seeded through
    `2024-06-28`, so it arrives on the `Ok` path and is nulled by D3's uniformity rule, not by
    the probe. Expectation: `SOLDIT` carries null provenance on its totals **and its rows**; the
    still-open asset keeps `price_date_used == "2024-06-28"`. The test's purpose — that a
    non-trading day reports the close it used — survives for the asset that still has one.
  - `tax_report_test.rs:306` (dated `realized_cumulative` equals undated `realized_pnl` for
    flat `SOLDIT`) must keep passing; the undated route is unchanged (D5), so the equality holds
    by construction.
  - `report_csv_test.rs:453 a_window_with_no_rows_is_a_header_and_nothing_else` has a
    fully-sold `QUIET` fixture and asserts `asset_totals[0].realized_cumulative != 0`. Must keep
    passing.
  - Verified as **not** breaking, so the implementer does not over-fix:
    `the_window_selects_the_sells_but_not_the_lots_behind_them`,
    `a_same_currency_asset_never_reports_a_rate_date`,
    `a_missing_fx_pair_is_a_422_that_names_the_pair_not_a_symbol`,
    `a_provider_outage_is_still_a_503_and_names_no_symbol`,
    `the_deadline_fails_closed_instead_of_returning_a_partial_report` (`:840` — it returns at the
    guard before `resolve_close`, so the probe never runs),
    `a_dated_fx_report_converts_to_base_currency_and_reports_the_rate_date_it_used` (`:570` — its
    asset is open),
    `market_value_is_converted_at_the_valuation_date_not_the_last_transaction_date`
    (`fx_pricing_test.rs:174`) and `fx_pricing_test.rs:114-171` — both call `calculate_lots`
    directly, which this change does not touch (D5), not the route,
    `test_replay_at_prices_the_market_value_at_the_valuation_date` (`tax_engine.rs:496`) and
    `test_replay_at_agrees_with_calculate_lots_when_both_look_at_today` (`:560`) — the latter is
    the only equivalence pin between `replay_at` (touched) and `calculate_lots` (explicitly
    untouched), and its fixture is USD/USD with 20 units open, so it will not record the new
    flat-case divergence. Add a flat case to it stating that divergence is intended.
- **Frontend:** `npm run generate-types` then `npm run lint` and `npm test`, alongside the
  `api.d.ts` diff.
- All eleven backend gates from `AGENTS.md`. No migration, so no `.sqlx` regeneration and no
  `check_migrations.sh` change.

## 8. Risks

- **A position that is open but has no price still fails the report** — including a window
  ending *before* a sale, for the same holding that now works after it (D6 item 4). Correctly:
  an open position genuinely needs a mark. That is the delisted-security gap in §3, left in
  place rather than papered over with a zero. Mitigation: D6's release note says so explicitly.
- **A flat foreign-currency asset whose pair is stale at `window.to` still fails**, via the
  prefetch, even when the database could answer every leg. Pre-existing, unchanged, and larger
  than it looks because it also refuses **open** positions — §10.2. Mitigation: named in G1 and
  in the release note rather than discovered later.
- **An open foreign asset with an unreachable close now pays a full per-transaction rate sweep
  before being refused**, where today it was refused before any rate work. Bounded by transaction
  count, on a path that already refuses; the probe cannot answer its question more cheaply
  without D1's rejected predicate.
- **Provenance fields now mean two things** in `asset_totals` (§6). Intended, asserted in §7, and
  disclosed in the release note rather than discovered in a tax document.
- **A flat asset's `replay()` runs where it previously did not** — the probe. Not measured, and
  not worth measuring: a personal-finance app, a report route that is not a hot path, and one
  indexed read per transaction.
- **`stats_engine` still silently values a delisted-but-open position at zero**, moving `twr`
  (D4). Unfixed, and larger in consequence than what this change fixes. Mitigation: §5.3's
  roadmap entry so it outlives this document.

## 9. Landing order

One PR, two commits:

1. §5.1 inside `replay_at`, plus a `replay_at` unit test on a **foreign flat** fixture with
   transaction-date rates seeded and no fresh row at the valuation date, asserting `Ok`,
   `open_lots.is_empty()`, `current_price_base == ZERO` and `fx_rate_date_used == None`. A
   same-currency fixture would pass before the change, since `fx_rate_date_used` is already
   `None` there. The fixture does reach the mock provider, which 404s rather than refusing the
   connection — that is what keeps it inside the no-network rule.
2. §5.2 at the report call site, plus the same-currency regression test (with the
   `report.totals` assertion), the uniformity test, the inconclusive-probe test, the FX test,
   the CSV assertion, the flat case added to the `replay_at`/`calculate_lots` equivalence pin,
   the updated expectation in `a_window_end_on_a_non_trading_day_reports_the_close_it_used`, and
   §5.3's artifacts. This is where `No price for GTQ1` stops.

## 10. Follow-ups this document records and does not fix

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
