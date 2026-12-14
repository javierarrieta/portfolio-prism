# Portfolio Tax Report and Portfolio Statement

*   **Author:** javierarrieta, with EGM brainstorm and draft support
*   **Status:** Proposed — reviewed, and **the open values are settled**. Five stages of EGM review
    are complete and applied; the six owner decisions (D1–D6) are applied; and the four values left
    open at the end of drafting — single-parameter dates, the missing-item cap, the elapsed-deadline
    constant, and the CSV summable-column convention — are decided in *Open questions* with their
    rationale. Nothing in this document is left for an implementer to invent.
*   **Date:** 2026-11-09
*   **Predecessor:** `2026-11-09-tax-report-and-statement-concepts.md`
*   **Sibling:** `2026-11-09-portfolio-statement-print.md` — the printable statement, split
    out of this document at the same time the pricing layer was. Everything about the
    statement lives there; this document keeps only where the statement touches the tax
    report.
*   **Blocked on:** `2026-11-09-pricing-layer-truthfulness.md` — dated FX,
    `historical_prices` uniqueness and the pricing result types. That work is **implemented and
    pushed** as `fix/pricing-layer-truthfulness` but not yet merged to `main`, so this document stays
    blocked until that branch lands. This document does not edit `currency_service.rs` or `lib.rs`.

## Overview

Two reports are added so the owner can produce capital-gains figures for a period they
choose, rather than only for the current moment.

The **tax report** is a CSV the owner loads into a spreadsheet and re-crunches. It lists
every sell dated inside a chosen `[start, end]` window at lot granularity, with the buy
lots each sell consumed, plus every lot still open at `end` with its unrealized gain or
loss at that date.

The **portfolio statement** is a page the owner reads or hands to someone: realized P&L
cumulative from inception and unrealized P&L as of today, printed by the browser. It takes
no date and needs no backend change, which is why it is specified separately in
`2026-11-09-portfolio-statement-print.md`. This document mentions it only where the two
share ground: the same run context, and the same rule that renderers do no arithmetic.

They are not two features with equal weight. The tax report is a dated-calculation change
plus a renderer; the statement is a renderer alone.

## The Problem

Capital gains tax in the owner's country is settled quarterly. Every quarter the owner
must answer: what did I sell in this window, at what cost basis, with what gain — and
what did I still hold at the window's end, and what was it worth.

Today the app cannot answer either question for a past date. `GET
/api/portfolios/<id>/tax-summary` computes realized P&L over *all* transactions and
prices everything at the latest available close. There is no date parameter anywhere. The
numbers exist on screen for "now" and cannot be asked about "31 December".

The only export in the app covers **one sell at a time**
(`frontend/src/utils/sellPnlCsv.ts`, reached from `SellPnlModal.tsx`). Producing a
quarterly report means opening the breakdown for every sell in the quarter and
assembling them by hand.

Three defects block this design. Each is a separate reviewed change that lands before any
report code, and each is enumerated under Prerequisites:

1.  **Foreign-currency assets cannot be priced at all.** `CurrencyService::get_rate`
    builds the Yahoo symbol as `EUR=USD`; the live endpoint returns "No data found" for
    that form and data for `EURUSD=X`. Any asset whose currency differs from the
    portfolio's base currency fails the request.
2.  **`get_rate` ignores its date argument.** It keys its cache on the requested date and
    then returns the latest close in the series, so the stored value looks correctly dated
    and is not. `tax_engine.rs:403` already calls it per transaction with past dates, so
    existing multi-currency figures are already converted at today's rate.
3.  **`historical_prices` has no unique constraint.** `INSERT OR REPLACE` therefore always
    inserts, so every fetch appends duplicate rows and "the close on date X" becomes an
    arbitrary row among N.

A dated report built on top of those three changes figures without changing any visible
signal.

## Goals

*   **Goal 1 — windowed realized P&L.** For any `[start, end]`, the sum of per-lot P&L
    over the sold-lot rows of an asset equals that asset's `realized_in_window`, compared
    as exact decimals at the stored scale, and the sum over assets equals the portfolio
    rollup. This holds for FIFO, LIFO and HYBRID. Separately: when `start` is the
    portfolio's first transaction date and `end` is the `tax-summary` pricing date, that
    same sum equals the asset's `realized_pnl` from `tax-summary` under the same strategy
    and threshold. `tax-summary` has no window, so that second equality is only claimed
    for inception-to-date; it is not claimed for a mid-year window.
*   **Goal 2 — unrealized as of a date.** For any `end`, the sum of per-lot unrealized
    gain over the open-lot rows equals that asset's `unrealized_at_end`, computed at the
    same date and the same close (`price_date_used`).
*   **Goal 3 — the quarterly workflow is a few clicks.** Quarter and current-year presets
    fill `start` and `end`; the default is the current year to date, not December 31, so
    the default request is never rejected as a future date. The two date inputs remain for
    every case a preset does not cover.
*   **Goal 4 — reproducibility.** Given the same inputs *and the same recorded pricing
    inputs*, the same numbers come out on regeneration. The CSV records the strategy, the
    threshold, the portfolio base currency, the requested date range, the
    `price_date_used` and `fx_rate_date_used` per asset, and a `price_source` flag saying
    where each value came from. *(Amended 2026-12-13: when the request's `kinds` excludes
    `OPEN_LOT` no close is resolved, so those three provenance columns are empty for that
    asset and the realized figures come from the recorded transaction prices and their
    transaction-date FX rates. The selection is echoed in `context.kinds` in the JSON; it is
    not a CSV column.)* The printable statement prints a **subset** — portfolio, base
    currency, strategy, threshold, and its own dates — and no per-asset pricing provenance,
    because it renders the undated response, which carries none. See
    `2026-11-09-portfolio-statement-print.md`, *Non-Goals*. The pricing-layer fixes are what make this hold; a split recorded after the fact
    legitimately
    changes a regenerated file, and the run context is where that is visible.
*   **Goal 5 — no silent wrong numbers.** A price or FX rate that cannot be obtained fails
    the request and enumerates the missing symbols and currency pairs in one response, up
    to a stated cap, with a count of what was omitted. Where a date falls on a non-trading
    day, the file states the date actually used. No column is silently substituted, and the
    file states which columns are legal to sum.
*   **Goal 6 — a printable statement.** Specified in
    `2026-11-09-portfolio-statement-print.md`, which owns the printed page, its print
    stylesheet and its verification. What this document owes that one is a payload whose
    totals are complete and server-owned, so the statement never has to add anything up.
*   **Goal 7 — existing figures move only where declared.** Every change to numbers on
    existing endpoints is named and ships with its own note. Within this document the only
    such change is the `TaxLot` fix, which corrects two Holdings columns currently fed from
    one value. The dated-FX fix, the `historical_prices` uniqueness fix and the pricing
    result types move figures too, but they belong to
    `2026-11-09-pricing-layer-truthfulness.md` and are declared there.

## Non-Goals

*   **No server-side PDF, and no PDF dependency.** Browser print-to-PDF only; see
    Alternative A for the cost.
*   **No tax computation.** The reports emit realized and unrealized figures and the
    short-term/long-term bucket the engine already produces for HYBRID. They do not apply
    tax rates, thresholds or allowances, and they do not know the owner's jurisdiction.
*   **No dividends or income.** The app does not record them.
*   **No cross-portfolio report.** One portfolio per report, as a scope limit rather than
    a correctness proof — two portfolios can share a base currency, in which case a
    combined total would be legitimate, and that is still out of scope.
*   **No pricing-provider failover or caching layer.** No batching frameworks, no
    concurrent fan-out, no new timeout knobs. The outbound work set is shrunk instead.
*   **No re-anchoring of HYBRID `threshold_days` to the as-of date.** It is measured from
    each sell, as the engine already does, so an already-filed quarter cannot reclassify
    itself when regenerated.
*   **No term classification on open-lot rows.** The engine has no such field, and this
    design does not add one.

## Risks and Non-Functional Requirements

| Risk | What it is | Mitigating section |
| :-- | :-- | :-- |
| Existing figures move | The pricing-layer document's four changes each move numbers on endpoints the owner already trusts | Goal 7 and the Dependency section: those changes ship alone, with their own notes |
| Late-recorded splits | A split entered after a period is filed changes in-window cost basis on regeneration, and concurrent first-sync requests can double a split | Out of scope, issue #50. The run context states splits are as recorded; the dated path does not sync |
| Outbound cost and elapsed time | `replay` converts per transaction (`tax_engine.rs:403`); the process throttle is roughly five requests per second (`currency_service.rs:14`); `k8s/ingress.yaml` sets no `proxy-read-timeout`, so the ingress-nginx 60 s default applies, against roughly 33 s worst case per unreachable host (10 s reqwest timeout, `MAX_RETRIES = 3`, 1 s/2 s backoff) — and one asset can make two such calls, a price and an FX pair | Pricing-layer work-set shrink; the route's 20 s elapsed deadline, checked **between outbound calls** so the worst case is 53 s and not 66 s past a clean check, which would surface as an ingress 504 instead of the typed 503 |
| Access posture | A parameter-dependent access rule on an existing route is invisible to the grep-based gate | Access level: one rule for both paths, proven by `isolation_test.rs` |
| Print fidelity | Owned by the statement document, which ships that slice unverified by design (no CI browser job; issue #45) | `2026-11-09-portfolio-statement-print.md`, Risks |
| Single-replica assumptions | SQLite write behaviour assumes one pod; a rolling update with default maxSurge runs two for a window | State the dependency in the deployment manifest review |

## Technical Plan (Architecture)

The design has four layers, and the seams between them are the point: the engine computes
lot state at a date, the pricing layer resolves a value for a date, the route assembles a
typed payload whose totals are owned by the server, and the frontend renders that payload
two ways without doing arithmetic of its own.

```text
                    frontend/src/components/ReportControls.tsx
                    (date range, strategy, quarter presets)
                         |
            +------------+-------------+
            |                          |
   CSV: ?format=csv, server       Statement print view
   bytes from the same totals     formatters.ts, display rounding
   curl-reproducible              no summation, no controls
            |                          |
            +------------+-------------+
                         |  reads one payload, derives nothing
     GET /api/portfolios/<id>/tax-summary
              ?strategy&threshold_days[&from&to]
                    |  Access::Viewer, dated or not
        route: filter transactions to date <= end
                    |
        TaxLotEngine::replay_at(end)  -> (open_lots, sell_breakdowns)
                    |                          |
        pricing layer: close on/before end   realized uses recorded
        + FX on/before end, per pair range   tx prices, no quote
                    |
        Yahoo chart (period1/period2) + historical_prices
```

**Terminology.** The query parameters are `from` and `to`. Prose writes the window as
`[start, end]`. `replay_at(transactions, end, valuation_date, …)` takes `end` for
transaction filtering and `valuation_date` for FX; when the caller passes no valuation
date, `valuation_date = end`. There is no `as_of` parameter. Per-asset close dates are
`price_date_used` everywhere, including on rows; per-pair FX dates are
`fx_rate_date_used`. The open-lot gain fields are `unrealized_gain_loss` and
`unrealized_roi`, and they are the per-lot components of
`AssetTotals.unrealized_at_end`. The sold-lot P&L column is `lot_pnl`, which is
`LotMatch.pnl` renamed for the CSV.

### Dependency: the pricing layer

Four defects block this design. Three of them — dated FX, `historical_prices` uniqueness,
and honest pricing result types — are not part of this feature. They are a live bug fix
with their own blast radius and their own release note, and they are specified in
**`2026-11-09-pricing-layer-truthfulness.md`**, which this design is **blocked on** rather
than a subset of.

What this design takes from that document:

*   `get_rate` that actually honours its date argument, with `EURUSD=X` symbology and a
    per-pair series cache. Without it, a dated multi-currency report issues roughly one
    outbound call per transaction — about 200 for the flagship portfolio — against a
    process-wide throttle of roughly five requests per second
    (`currency_service.rs:14`).
*   `UNIQUE` `(symbol, date)` on `historical_prices`, so "the close on date X" is one row
    rather than an arbitrary one among N. Without it no as-of price is reproducible and
    Goal 4 is unreachable.
*   Pricing result types distinguishing `NoData` from `ProviderUnavailable`. The error
    contract below is meaningless without them.
*   A seedable FX store. Rates currently live only in a process `HashMap`
    (`currency_service.rs:125`), so no dated multi-currency test can be hermetic until they
    are persisted.

The fourth defect is **out of scope**, tracked as issue #50.

**Known limitation — split sync runs on read paths.** `sync_splits_for_asset` is a `GET`
that writes: `analytics.rs:65` calls it per asset, and its dedupe is a `SELECT COUNT(*)`
then `INSERT` with no transaction and no unique constraint (`currency_service.rs:46`, `:60`),
so concurrent requests can both insert the same split row and double the adjusted share
count, and a split dated after `end` that gets inserted retroactively changes in-window cost
basis. The rule this design follows is the one the single-sell P&L route already follows: the
dated path does not sync splits, and the run context states that splits are as recorded.
This design does not detect unrecorded splits; it reports the split rows that exist.

What that rule does **not** do is fix the race or make a late-recorded split impossible. It
makes the report honest about which split rows it saw. Where the write should go instead has
no answer in this deployment — `main.rs:63` is a plain `.launch()` with no Rocket tasks and
`k8s/` has no CronJob or Job — and is issue #50, along with the transaction and unique
constraint that would make a double insert impossible rather than unlikely.

### The engine change: one public dated replay

`calculate_lots` is not parameterised. Three separate changes are required, and doing the
obvious thing — adding a single date argument — introduces three bugs.

1.  A new public entry point, `replay_at(transactions, end, ...)`, returning **both** the
    open lots and the per-sell breakdowns from a single pass. Today `replay` is private
    and `calculate_lots` discards the breakdowns after summing them, so per-sell rows are
    only reachable through `sell_breakdown`, which replays the entire asset history per
    sell and re-enters the FX lookup per transaction.
2.  The valuation date becomes an explicit parameter. Today the FX rate for market value
    is taken at `latest_date`, derived from the last transaction in the list
    (`tax_engine.rs:549-551`), so truncating the list silently moves the FX date to the
    last transaction before `end`. That is a different date from the one the caller
    requested, and it is not the on-or-before lookup the pricing rule defines.
3.  The `date <= end` filter runs **before** sorting and matching, because the split branch
    rescales every lot in scope.

Prefix replay itself needs no engine change: the engine already documents that a sell's
matches depend only on transactions at or before it (`tax_engine.rs`, matching loop). Both report shapes are then filters
over one result — cumulative realized is the sum of all breakdowns, window realized is
the sum of breakdowns whose sell date falls in `[start, end]`. There is one engine
function and two selections.

### Pricing resolution

Realized P&L needs no market quote: it is computed from recorded transaction prices. It
is **not** quote-free for a foreign-currency asset, however — `replay` converts each
transaction at its own date's rate (`tax_engine.rs:403`), so realized conversion is the
largest outbound consumer in this design, roughly one `get_rate` call per transaction on a
cold cache. The work-set shrink below has to reach that call site or it shrinks nothing
that matters.

Only the unrealized half needs a close, and it needs exactly one close per asset: the last
close **on or before** the requested date, within a bounded lookback. A bounded lookback is
what stops a symbol delisted years ago from pricing off a stale close it is technically
entitled to.

The same on-or-before rule applies to FX, which has no quote on weekends or market
holidays. FX is fetched **once per currency pair as a range** and looked up locally, not
once per transaction date. That requires the cache to stop being keyed by date: it is
currently `HashMap<(String, String, NaiveDate), Decimal>` (`currency_service.rs:125`) and
the URL carries no range (`:236`), so "one range per pair" is a change of cache value type
to a dated series, not a key version. Without that change the per-transaction path keeps
issuing one call per distinct transaction date — about 200 for the flagship 20-asset
multi-currency portfolio — against a process-wide throttle of roughly five requests per
second (`currency_service.rs:14`).

Failures are collected, not raised on the first one: the route resolves every asset first,
then returns one error naming the missing symbols and currency pairs, up to the cap in the
error contract. A missing FX rate is a pair, not a symbol, and the response says which it
is.

### The payload

The backend owns every number. The response is a typed `ToSchema` struct — not
`serde_json::Value`, which is what `tax-summary` declares today and which leaves the
generated schema empty (`analytics.rs:16`, producing `"schema": {}` in the committed
spec) — with every money field serialized as a decimal string: `decimal_json` for
required money (`db_types.rs:22`) and `decimal_opt_json` for nullable money
(`db_types.rs:73`, the helper `schemas.rs:199-216` already uses for `roi`).

It carries three groups:

*   **Run context:** portfolio id and name, base currency, strategy, `threshold_days`,
    the requested `[start, end]`, the row kinds the request selected (`kinds`, in the JSON),
    the `price_date_used` and `fx_rate_date_used` per asset, a `price_source` flag per asset —
    all three provenance fields are null when the selection resolved no close — and a
    statement that splits are as recorded.
*   **Totals:** per-asset `realized_in_window`, `realized_cumulative`,
    `unrealized_at_end`, `market_value` and `cost_basis`, plus a portfolio rollup carrying
    exactly those five fields summed across assets. Computed in Rust from the same replay
    that produced the rows. `ReportContext` is the single authority for `strategy` and
    `threshold_days`; the response does not repeat them at top level.
*   **Rows:** `SOLD_LOT` and `OPEN_LOT` carry lot-level values only; `UNMATCHED` carries a
    sell id and an unmatched quantity — the quantity no buy lot covers — with all money
    cells null. *(Amended 2026-12-13: `?kinds=` selects which of the three are emitted and
    defaults to `SOLD_LOT,UNMATCHED`, so an `OPEN_LOT` row is now asked for rather than
    assumed. The realized and basis figures are not filtered with the rows, but the two that
    need a market mark — `market_value` and `unrealized_at_end` — are `null` unless
    `OPEN_LOT` was selected, and a selection without it resolves no close.
    `../../release-notes/2026-12-13-tax-report-defaults-to-realized-rows.md`.)*

Renderers must not sum row values. The CSV writes the server-computed totals verbatim and
states which columns are legal to sum. A total derived in TypeScript is a double and
cannot reproduce exact decimal equality against `tax-summary`.

### The renderers

The CSV is produced by the server, not assembled in the browser. The same route answers
`?format=csv` and serializes the payload it already computed, so the file is emitted where
the exact decimals live. This is the direct consequence of putting every number on the
server: a total that must equal `tax-summary` to the decimal should not be re-rendered
through a double on its way to a file. It also makes Goal 4 testable — `curl --cookie`
reproduces the bytes — which the client-side builder could not promise. Feasibility is
verified rather than assumed: authentication is an HttpOnly session cookie that the guard
reads and never consults `Authorization` (`backend_rust/src/auth/guard.rs:103`), and `/api`
is same-origin in both dev and prod (`frontend/nginx.conf:12`), so a plain `<a href>`
carries the session. No route is added, so the route-surface counts do not move.

The JSON variant stays a documented public surface, not an internal intermediate: the
OpenAPI schema, the regenerated spec and the generated types are all kept, so the payload is
usable outside this frontend.

The statement is a React view with a print stylesheet, specified in
`2026-11-09-portfolio-statement-print.md`. It renders the payload's totals through
`frontend/src/utils/formatters.ts` and derives nothing of its own, which is the only
requirement this document places on it.

### Sequencing

The cut line is the realized/unrealized seam, not the two reports. Everything left of it
touches no network.

| Slice | Ships | Reaches network in tests? | Blast radius on existing figures | New-code risk |
| :-- | :-- | :-- | :-- | :-- |
| Out | The pricing-layer changes: dated FX, `historical_prices` uniqueness, pricing result types | no | figures move for every foreign-currency asset | moderate |
| 1 | Statement at today's date — **owned by the statement document**, pure frontend over the existing tax-summary payload | no | none | low |
| 2 | `replay_at` in the engine, unit tests only | no | none | contained |
| 3 | Tax report CSV, sold-lot rows only — the quarterly realized figure, served by the route | no | none | moderate |
| 4 | Open-lot rows, the pricing rule, and the failure contract | **yes** | none new here — the pricing-layer document's result types stop failed lookups returning zero | **the risky piece** |

There is no slice 5. An earlier revision had the statement switch to the dated payload; the
statement now renders today's figures only, so the dated work never reaches it. Slice 1 is
listed here to keep the ordering honest — it is sequenced first, but it is specified and
delivered by the statement document, and nothing in this document depends on it.

### Decided during drafting

Five items were open when the Technical Plan was first written. They are settled here, and
the predecessor RFC is the source for the first one.

**Route.** Reports extend `GET /api/portfolios/<id>/tax-summary` with two optional query
parameters rather than adding a route. Absent `from` and `to`, the endpoint behaves exactly
as it does today. This is the RFC's decision; an earlier revision of this draft drew a
separate `/tax-report` route, which contradicted the rejection recorded as Alternative B.

**Access level.** Every call to `tax-summary` requires `Access::Viewer`, dated or not. There
is no parameter-dependent access rule, and the route already requires `Viewer`
(`analytics.rs:30`), so this is a statement of intent rather than a behaviour change. An
earlier revision of this draft required `Editor` for dated calls, and that was dropped on
review: it does not bound cost — an `Editor` can issue the same expensive request as often
as a `Viewer` can — so it would only have restricted who gets to be slow. The grep-based
access gate cannot see a parameter-dependent rule on an existing route, so
`tests/isolation_test.rs` covers the dated variant.

**Elapsed deadline, not a concurrency guard.** An earlier revision of this draft carried a
per-user in-flight slot plus a per-request outbound budget in a new `report_guard.rs`. Both
are removed. The slot bounds concurrency rather than cost — the same objection this document
raises against an `Editor` rule — the budget duplicates a bound the pricing-layer series
cache already enforces structurally (about 22 outbound calls for the flagship portfolio),
and neither could reach the code that would decrement it.

What remains is a wall-clock bound, because the real hazard is elapsed time. **The constant is
20 s**, defined as `const REPORT_DEADLINE: Duration = Duration::from_secs(20)` beside the route.

It is checked **between outbound calls, not between assets**, and the difference is what the number
is for. Worst case for one unreachable host is 33 s — three attempts at the 10 s reqwest timeout
(`currency_service.rs:290`, `MAX_RETRIES = 3` at `:15`) plus the 1 s and 2 s backoff. One asset can
make two unreachable calls, a price and an FX pair, so a deadline checked only between assets can be
followed by 66 s of work. The ingress carries no `proxy-read-timeout`, so the ingress-nginx 60 s
default applies, and 66 s past a clean check produces a 504 from the ingress instead of the designed
503 — the user loses the typed body, `retryable`, and the whole point of failing closed. Checking
between calls bounds the worst case at 20 s + 33 s = 53 s, with 7 s of margin.

The route records its start and stops attempting further work once elapsed time passes the deadline,
then **fails closed**: the existing 503 with `retryable: true` and no partial payload. A partial tax
report is the outcome Goal 5 exists to prevent, so "return what was collected" is not an option. The
deadline cannot preempt an in-flight outbound call; it can only refuse the next one.

A cold large portfolio can legitimately exceed 20 s and 503 once, then succeed on retry, because the
first attempt warmed the per-pair series cache. That is the design working rather than failing, and it
belongs in the release note: without it a first request after a deploy reads as a bug. The test does
not wait 20 s — the deadline is a parameter of the report function alongside the start `Instant`, so a
test passes `Duration::ZERO` with two assets and the check trips after the first.

**Error contract.** Two failure classes, one typed body, produced by a custom Rocket
`Responder` in the style of the auth `Unavailable` responder
(`backend_rust/src/auth/routes.rs:33-52`): HTTP 422 for "no data exists at or before this
date for this symbol or currency pair", HTTP 503 for "provider unreachable or throttled".
`retryable` is `false` for 422 and `true` for 503. An elapsed-deadline failure uses the same
503 with `retryable: true`. Validation failures — `from > to`, a future date, an unparseable date, an
unrecognized strategy, a negative `threshold_days` — also return 422, with
`ErrorBody.error` naming the offending parameter and `missing_prices` and `missing_rates`
empty; no-data failures return 422 with those lists populated. On any error the route
returns only the error body, and the frontend does not call `downloadCsv` when the request
fails, so no partial file reaches the owner. **The missing-item lists are capped** — 20 entries in
`missing_prices`, 10 in `missing_rates` — because the list is for a human to read and a portfolio with
200 unpriced symbols needs the count, not the list. Truncation is never silent: the body carries
`missing_prices_total` and `missing_rates_total`, and the test seeds cap+1 and asserts the list length
equals the cap while the total equals cap+1.

This choice depends on the pricing-layer document's P4. The pricing layer cannot currently
distinguish "no data" from "could not ask": `get_price` returns `Decimal::ZERO` on every
failure (`currency_service.rs:267`), and `get_historical_prices` already returns a
`Result` (`:406`) but swallows the failure at five sites (`:429`, `:442`, `:449`, `:467`,
`:502`) and hands back the database fallback as `Ok`. That document changes them; this one
consumes the distinction. It is named here because the error contract is meaningless
without it, and because the change reaches the existing screen: `get_price` is called from
`analytics.rs:73` and `stats_engine.rs:180`, and `get_historical_prices` from
`stats_engine.rs:139`.

**Date parameter semantics.** `from` and `to` are `YYYY-MM-DD`, both inclusive, evaluated in
UTC. `Transaction.date` is a `DateTime<Utc>` (`models.rs:35`), not a date, so "a sell at any
time on `to` is inside the window" requires an explicit conversion — `date.date_naive() <=
to` — and `replay_at`'s `end` parameter is a `NaiveDate`. Absent parameters reproduce
current behaviour: all transactions, priced at the latest available close. `from > to`, a
`from` or `to` in the future, and an unparseable date are all HTTP 422. **Either parameter alone is
legal.** `to` alone means cumulative from the portfolio's first transaction through `to`; `from` alone
means `from` through today. Both-or-neither was rejected: it forces every caller to invent a start
date, and an invented start silently changes the number, which is worse than an explicit open end. The
dominant quarterly query — "gains through 30 June" — is `to` alone. The cost of an open end is that the
answer moves with the clock, and the mitigation is already required for other reasons: the response and
the CSV echo the *effective* range, so an open end is visible in the artifact rather than inferred by
the reader.
`strategy` is validated strictly on the dated path: absent means FIFO,
present-but-unrecognized is a 422 naming the accepted values, rather than the silent
fallback to FIFO that both `tax-summary` (`analytics.rs:217-221`) and the single-sell P&L
route do today. Extending strict validation to the undated path reverses a standing
rejection recorded in
`docs/superpowers/reviews/2026-11-05-sell-pnl-breakdown.md` and is tracked under Open
Questions. `threshold_days` must be non-negative; a negative HYBRID threshold classifies
every holding as long-term and is not a meaningful input.

### Reconciliation with the predecessor

The draft was compared against the RFC after drafting. It contained one contradiction and
six additions; each is resolved below.

The RFC's non-goals excluded *"concurrency work, batching frameworks, cache layers or
timeout knobs beyond the work-set shrink."* The removed cost guard was beyond that shrink,
and the RFC was amended while it was in the plan. With the guard gone the amendment is no
longer needed for a guard, but the replacement is still a cache layer and a timeout knob, so
the amended wording in the RFC
(`2026-11-09-tax-report-and-statement-concepts.md`, Non-Goals) still has to be revisited
rather than simply reverted.

The owner accepted six decisions the RFC did not raise: the pricing result types (now the
pricing-layer document's responsibility); the `TaxLot` fix; strict strategy and threshold
validation; bounding and versioning the FX cache (also the pricing-layer document's);
HTTP 429 in the error contract; and the `SOLD_LOT` row-kind name. The 429 decision is now
reversed — see Elapsed deadline above — leaving four standing. Two of those
change existing endpoint behaviour — the result types and strict strategy validation — and were decided
individually rather than folded in. `TaxLot` is corrected in place rather than worked
around, because the Holdings table renders "Remaining Qty" and "Original Qty" as two
columns fed from one value (`PortfolioDetail.tsx:322-323`, `:333-334`), so Original Qty is
meaningless today and the fix makes it correct. Strategy validation is strict on the dated
path, which has no back-compatibility obligation; extending it to the undated path is
tracked under Open Questions.

## Open Questions

None open from the predecessor RFC. Its five items are discharged here: totals ownership by
The payload and Alternative C; the error contract shape by Error contract; the access level
by Access level; date parameter semantics by Date parameter semantics; and the trading
calendar question by Pricing resolution's bounded lookback.

Open from this draft, each needing a decision before the slice that depends on it. **All of these are
now settled**, and are kept here because each was a real fork rather than an oversight.

1.  **~~Single-parameter dates~~** — **settled: either parameter alone is legal.** `to` alone is
    cumulative from the portfolio's first transaction; `from` alone runs through today. Both-or-neither
    would force an invented start date, and an invented start silently changes the number. The
    effective range is echoed in the response and the CSV so an open end is visible, not inferred.
    Rule and rationale in *Date parameter semantics*.
2.  **~~Numeric constants~~** — **settled.** The bounded lookback and the cache bound are owned by the
    pricing-layer document and already merged as `FX_LOOKBACK_DAYS = 30`, `FX_SERIES_WINDOW_DAYS = 365`
    and `MAX_FX_SERIES_CACHED = 64` (`currency_service.rs:20`, `:26`, `:241`). The per-report outbound
    budget died with the cost guard (D2). The print page count moved to
    `2026-11-09-portfolio-statement-print.md`, which makes it a manual check. The missing-item cap is
    20 symbols and 10 rate pairs, with `missing_prices_total` / `missing_rates_total` so truncation is
    never silent; the elapsed deadline is 20 s, checked between outbound calls. Both in *Error
    contract* and *Elapsed deadline*.
3.  **~~P3's destination~~** — moved to issue #50. The interim rule is stated under
    Known limitation above.
4.  **~~Strict validation on the undated path~~** — **settled: dated-path only** (D6). The undated path
    keeps its silent fallback to FIFO, so "absent parameters reproduce current behaviour" still holds
    and the standing rejection in `docs/superpowers/reviews/2026-11-05-sell-pnl-breakdown.md` stands
    unamended.
5.  **~~The elapsed-deadline constant~~** — **settled: 20 s**, `REPORT_DEADLINE`, checked between
    outbound calls rather than between assets, because one asset can cost two unreachable calls and
    66 s past a clean check becomes an ingress 504 rather than a typed 503. Testable without waiting:
    the deadline is a parameter alongside the start `Instant`. See *Elapsed deadline*.
6.  **~~CSV summable-column disclosure~~** — **settled: caveats ride as columns; row 1 is always
    headers.** A leading `#` row is ruled out by evidence, not taste: `detectColumns`
    (`frontend/src/utils/csvParser.ts:25`) normalizes each cell of row 1 against `FIELD_ALIASES`, so a
    `#` row maps every column to `null` and the import silently yields nothing. The summable column is
    `lot_pnl`, separated by `row_type` — the predecessor's convention, already documented at
    `sellPnlCsv.ts:13-16`. The disclosure lives in the release note, not the file.

7.  **~~The print slice's verification gap~~** — moved to
    `2026-11-09-portfolio-statement-print.md`, which owns that slice and states the gap in
    its own Risks section.

## Alternatives Considered

### Alternative A: server-generated PDF for the statement

Moved to `2026-11-09-portfolio-statement-print.md`, which is where the statement's format
is decided. The rejection stands: browser print-to-PDF, no PDF dependency, no second
runtime in a 256Mi container.

### Alternative B: a new `/tax-report` endpoint

*   **Pros**: a clean, purpose-shaped contract; no risk of changing behaviour on the
    existing screen; free to evolve without touching `tax-summary`.
*   **Cons**: duplicates the per-asset loop the existing route already runs — access check,
    asset list, transactions, pricing, engine call, totals. A second code path can silently
    disagree with the screen the owner is reconciling against. Also breaks
    `tests/route_coverage_test.rs`, which hard-asserts the exact size of the `/api` surface.
*   **Reason for rejection**: the previous feature invested deliberately in the opposite
    property — server-derived totals, a reconciliation test that holds under all three
    strategies, and `split_applied` moved server-side precisely so a stale browser copy is
    not the source of truth. A parallel endpoint reintroduces exactly the drift that work
    removed, for the sake of two optional query parameters.

### Alternative C: rows-only payload, totals derived by the renderers

*   **Pros**: smallest payload; the backend cannot be wrong about a total it never sends;
    no possibility of totals and rows disagreeing.
*   **Cons**: every total would be summed in TypeScript, where the numbers are doubles, so
    exact decimal equality against `tax-summary` is unreachable. The summable-columns rule
    would have to be re-implemented in both renderers.
*   **Reason for rejection**: it fails Goal 1 by construction and creates the two-renderer
    drift the design exists to avoid. Chosen design puts every number on the server side.

### Alternative D: payload carries totals plus machine-readable column metadata

*   **Pros**: the "do not sum these columns" rule that `sellPnlCsv.ts` currently documents
    in a comment becomes machine-checked; a third renderer inherits the rule for free.
*   **Cons**: the metadata is a second contract that must be kept in sync with the rows, and
    a wrong metadata entry is worse than none because it is authoritative.
*   **Reason for deferral**: deferred rather than rejected on merit. There is one renderer
    family today and the rule can be enforced by test; add the metadata when a third
    consumer exists. See Future Improvements.

### Alternative E: two engine functions, one for window-realized and one for cumulative-realized

*   **Pros**: each report gets a function that returns exactly what it needs; no filter
    logic in the route; the two figures cannot be confused for each other.
*   **Cons**: both functions would run the same matching loop over the same transactions
    and differ only in which breakdowns they sum. Two entry points means two places to keep
    correct when the matching rules change, and a divergence between them is a tax figure
    that disagrees with itself.
*   **Reason for rejection**: a sell's matches depend only on transactions at or before it,
    so one prefix replay yields every breakdown, and cumulative realized is the sum of all
    of them while window realized is the sum of those whose sell date falls in the window.
    Both figures are filters over one vector, so a second function buys duplication and no
    clarity. The design states the reconciliation rule instead: when `start` is inception
    and `end` is the statement date, the two must agree, and that equality is a test.

### Alternative F: re-implement lot matching in TypeScript for the statement

*   **Pros**: the statement could compute a past as-of date with no backend change at all,
    since the browser already holds the raw transaction ledger.
*   **Cons**: a second implementation of FIFO, LIFO and HYBRID in a second language, with
    split adjustment and FX conversion also duplicated.
*   **Reason for rejection**: it breaks the engine's single-source-of-truth invariant,
    which the Rust code states outright — realized P&L is derived from the returned
    breakdowns by the caller and never accumulated on a separate path. Two implementations
    of tax lot matching that can disagree is the worst available outcome for a tax feature.

### Alternative G: an `asset_ids` subset parameter on the tax report

*   **Pros**: gives the owner an escape hatch when one unpriceable symbol blocks the whole
    report, which the fail-collect rule otherwise makes permanent.
*   **Cons**: a tax report is definitionally portfolio-wide, so narrowing it changes the tax
    answer while still presenting as complete. It also needs `require_asset_in` rather than
    a portfolio-level `require`, or it is an IDOR that the grep-based access gate will not
    catch.
*   **Reason for rejection**: a tax report is definitionally portfolio-wide, so narrowing it
    changes the tax answer while still presenting as complete. The same objection applies to
    the statement: the payload carries per-asset totals plus a portfolio rollup, and
    renderers must not sum, so a client-side subset filter can either sum the selected
    assets' totals — the forbidden arithmetic, and a double by Alternative C's own argument
    — or print a rollup describing a different asset set than the rows beneath it. That is
    the worst place to do it, because the statement is the artifact handed to an adviser. No
    subset anywhere. The pricing failure this was meant to soften is handled by Goal 5
    instead.

### Future Improvements

*   Column metadata on the payload (Alternative D), once a third consumer exists.
*   A `price_source` breakdown richer than a flag, if a second pricing provider ever exists.
*   The split-sync destination, now issue #50.

--------------------------------------------------------------------------------

## Detailed Implementation Plan

Sequenced by the slices in the Technical Plan. Slice numbers are given per file; a file
appearing in more than one slice is touched more than once.

### Target Files to Create/Modify

### Moved to the pricing-layer document

Files 1 and 2 of the original list — `backend_rust/src/services/currency_service.rs`
and `backend_rust/src/lib.rs` — carried the dated-FX rebuild, the
`historical_prices` uniqueness fix, the cache work and the result-type change. They are
specified in **`2026-11-09-pricing-layer-truthfulness.md`**, which this design depends
on. Nothing in this document edits those two files.

#### 3. Deleted — no report guard

The original plan put a per-user in-flight slot and a per-request outbound budget in a new
`backend_rust/src/report_guard.rs`. It is removed. The slot bounds concurrency rather than
cost, which is the argument this document itself uses to reject an `Editor` rule; the
outbound budget duplicates a bound the pricing-layer series cache enforces structurally; and
the type could not reach the code that would decrement it, because `CurrencyService::new()`
takes no arguments and has 24 call sites. What replaces it is the elapsed deadline in the
route, described under Error contract and in file 6.

#### 4. `backend_rust/src/engines/tax_engine.rs` (Modify) — slices 2, 4

*   **Type / Scope**: the tax lot engine.
*   **Proposed Changes**:
    *   Add a public `replay_at(transactions, end, valuation_date, ...)` returning both open
    lots and per-sell breakdowns from one pass. `replay` is private today and
        `calculate_lots` discards breakdowns after summing them.
    *   Make the valuation date an explicit parameter. Today the FX rate for market value is
        taken at `latest_date`, derived from the last transaction in the list, so truncating
        the list silently moves the FX date.
    *   Filter to `date <= end` before sorting and matching, because the split branch
        rescales every lot in scope.
    *   Fix `TaxLot` — **assigned to slice 3, not slice 2**, because `TaxLot` is defined in
        `schemas.rs:89-102`, is registered in `openapi.rs:35`, and appears in the committed
        `docs/openapi/openapi.json`, which CI diffs byte-for-byte. Landing it in slice 2
        fails CI and ships an undeclared change to a live endpoint's response shape.
        `original_qty` and `remaining_qty` are both set to the already-decremented `lot.qty`
        (`tax_engine.rs:587-588`), so the originally-bought quantity is unrecoverable, and
        the struct carries no buy transaction id. The buy id already exists upstream as
        `InternalLot.source_tx_id` (`tax_engine.rs:366`) and `LotMatch.buy_transaction_id`
        (`schemas.rs:134`), so this is a field addition, not new plumbing. Existing
        assertions that pin the buggy equality and must move with it:
        `tests/analytics_test.rs:51-52` and
        `frontend/src/test/components/PortfolioDetail.test.tsx:184-185`.
    *   Unit tests: prefix replay equals full replay for realized P&L under FIFO, LIFO and
        HYBRID; a sell after `end` is excluded; a **split after `end`** does not move
        in-window cost basis; HYBRID matches are unchanged, pinning that `threshold_days`
        stays measured from each sell.

#### 5. `backend_rust/src/schemas.rs` (Modify) — slice 4

*   **Type / Scope**: request and response types, plus the `TaxLot` fix moved from file 4.
*   **Proposed Changes**: typed report payload, every money field serialized as a decimal
    string — `decimal_json` (`db_types.rs:22`) for required money and `decimal_opt_json`
    (`db_types.rs:73`) for nullable money, since `UNMATCHED` carries nulls and "nulls are
    nulls" is a stated rule. Shape:

```text
ReportContext   portfolio_id, portfolio_name, base_currency, strategy, threshold_days,
                requested_from, requested_to
AssetTotals     asset_id, symbol, realized_in_window, realized_cumulative,
                unrealized_at_end, market_value, cost_basis,
                price_date_used, fx_rate_date_used, price_source, fx_applied, split_applied
ReportRow       row_type: SOLD_LOT | OPEN_LOT | UNMATCHED
                SOLD_LOT: sell + lot fields, mirroring LotMatch; LotMatch.pnl is
                          exposed as lot_pnl
                OPEN_LOT: buy_date, buy_transaction_id, original_qty, remaining_qty,
                          unit_cost, price_date_used, market_value,
                          unrealized_gain_loss, unrealized_roi
                UNMATCHED: sell id, unmatched_qty, money cells null
ReportResponse  context, asset_totals: [AssetTotals],
                totals: {realized_in_window, realized_cumulative, unrealized_at_end,
                         market_value, cost_basis},
                rows: [ReportRow]
ErrorBody       error, missing_prices: [symbol], missing_rates: [{from,to}],
                missing_prices_total, missing_rates_total, retryable
```

    `row_type` is an exhaustive enum both renderers must switch on. Nulls are nulls, not
    zeros, so a consumer can tell "not applicable" from "zero". `price_date_used` on a row is
    the asset-level `price_date_used` repeated — one close per asset, not one per lot.

#### 6. `backend_rust/src/api_routes/analytics.rs` (Modify) — slices 3, 4

*   **Type / Scope**: the `tax-summary` handler.
*   **Proposed Changes**: add optional `from` and `to`, and an optional `format` whose only
    non-default value is `csv`; with `format=csv` the handler serializes the same payload
    through `report_csv` and returns `text/csv` with a `Content-Disposition` filename, and
    an error in that mode returns the typed JSON error body, not a CSV. Rocket's `Either`
    responder or an enum responder in the style of `auth/routes.rs:33-52` carries the two
    shapes; **whether utoipa can declare both content types for one status without a
    hand-written `ToResponse` is unverified and must be settled in this slice.** Access stays `Access::Viewer` for
    every call, dated or not. When the parameters are present: validate the dates and the
    strategy strictly; filter transactions to `date <= to`; call `replay_at`; build
    `AssetTotals` and rows server-side so no renderer sums anything; resolve prices with the
    collected-failure rule and return the typed error body with 422 or 503. Stop attempting
    further outbound calls once elapsed time passes `REPORT_DEADLINE` (20 s; checked between calls,
    not between assets — see Elapsed deadline) and return the 503 with no partial payload. Replace the
    `.map_err(|_| Status::InternalServerError)` erasure on this handler.
*   **Also in scope, and needed before the dated path**: normalize `strategy` on the **undated**
    path too, not only when `from`/`to` are present. Today the handler defaults but does not
    normalize (`analytics.rs:59`, `strategy.unwrap_or_else(|| "FIFO".to_string())`), and the
    engine's match falls through to FIFO ordering for any unrecognized string, so
    `?strategy=average_cost` reports `average_cost` while the engine silently used FIFO. The
    sibling sell-P&L route already fixed exactly this (`analytics.rs:216-222`, whose comment reads
    *"so the modal can never name a matching method the engine did not use"*). This is what the
    printable statement's run-context line depends on being able to claim: until it lands, the
    statement can only say "the strategy the app sent", not "the strategy the engine used".

#### 7. `backend_rust/src/openapi.rs` (Modify) — slice 4

*   **Type / Scope**: OpenAPI registration.
*   **Proposed Changes**: register the new report types in `components(schemas(...))` in
    `openapi.rs:26-40` — utoipa derives the query parameters from the Rocket route
    attribute (`analytics.rs:21`), so adding `&<from>&<to>` documents them automatically;
    what does not happen automatically is schema registration, and an unregistered type
    produces a `$ref` to nothing. Also replace the `body = serde_json::Value` declaration
    for this route with the typed response, so the generated schema is no longer empty.

#### 8. `backend_rust/tests/tax_report_test.rs` (Create) — slices 3, 4

*   **Type / Scope**: integration tests, hermetic.
*   **Proposed Changes**: the three reconciliation equalities, inlined rather than referred
    to by number: (a) the sum of sold-lot `lot_pnl` for an asset equals that asset's
    `realized_in_window`; (b) with `from` at the first transaction date, that sum equals
    `tax-summary`'s `realized_pnl` for the asset; (c) the sum of open-lot
    `unrealized_gain_loss` equals `unrealized_at_end`. All compared as exact decimals under
    FIFO, LIFO and HYBRID.

    Seeding follows the pattern the prior review record
    (`docs/superpowers/reviews/2026-11-05-sell-pnl-breakdown.md`) established after the
    sell-pnl suite went from 1.33 s to 5.67 s by reaching the network: seed
    `historical_prices` and pre-seed `split_sync`. Two gaps must be closed before this file
    can deliver what it claims. **There is no FX table** — `get_rate` takes no pool and reads
    only the process cache (`currency_service.rs:125`) — so a dated multi-currency test
    cannot be hermetic unless the pricing-layer document persists rates into
    `historical_prices` under
    `EURUSD=X`; and **there is no provider seam** — `CurrencyService::new()` takes no
    configuration and the Yahoo URL is hardcoded at `:236`, `:303`, `:421` and `:574` — so
    "an unreachable provider returns 503" cannot be written today. Seed every date the way
    `analytics_test.rs:171-183` does and there are no calendar gaps, so the non-trading-day
    case needs a deliberately gapped seed.

    Cases: window equals the sum of per-sell breakdowns; cumulative equals all-time
    `tax-summary`; a non-trading `to` resolves to the prior trading day and reports the date
    used; a missing price returns 422 naming every missing symbol; an unreachable provider
    returns 503 with `retryable: true`; and `from > to`, a future `from` or `to`, an
    unparseable date, an unknown strategy and a negative `threshold_days` each return 422.

#### 9. `backend_rust/tests/isolation_test.rs` (Modify) — slice 4

*   **Type / Scope**: the real cross-user authorization matrix.
*   **Proposed Changes**: add the dated variant of `tax-summary` to the path list, and add a
    case proving a non-owner cannot request a dated report. Note that `access.rs:37-57`
    grants `Access::Owner` to the owner and nothing to anyone else — there is no membership
    table — so a "`Viewer` collaborator can request a dated report" case cannot be written
    until sharing exists. No guard cases: the guard was removed, so there is no slot to test.
    The grep-based gate cannot see an access-level choice on an

#### 10. `backend_rust/tests/route_coverage_test.rs` and `backend_rust/tests/auth_test.rs` (Modify) — slice 4

*   **Type / Scope**: route surface and unauthenticated sweep.
*   **Proposed Changes**: no route is added, so the three hard counts stay at 15 and 13
    (`route_coverage_test.rs:140`, `:262`, `:275-278`; `to_document_path` at `:86-92`
    truncates at `?`, so added query parameters leave them intact). `auth_test.rs:46`
    special-cases the tax routes to append strategy parameters; there is one tax-summary
    route, so covering the dated variant means a second parameterised pass over the same
    path, not a new entry. The comment at `auth_test.rs:43-45` claiming the tax routes
    require a strategy is already false — `analytics.rs:59` defaults to FIFO — and must be
    corrected in the same change.

#### 11. Moved to the pricing-layer document

The existing reconciliation tests move with the dated-FX fix, which lives in
2026-11-09-pricing-layer-truthfulness.md. Nothing in this document needs that file: no
expectation there assumes FX conversion at the latest rate.

#### 12. `docs/openapi/openapi.json` (Regenerate) — slice 4

*   **Type / Scope**: committed API contract, diffed by CI.
*   **Proposed Changes**: regenerate with the command in `AGENTS.md`.

#### 13. `frontend/src/types/api.d.ts` (Regenerate) — slice 4

*   **Type / Scope**: generated API types.
*   **Proposed Changes**: regenerate via `npm run generate-types`. Note that nothing
    currently imports `api.d.ts` — a repo-wide grep finds only the package.json script line
    — while every renderer uses the hand-written types in `frontend/src/types.ts`
    (`TaxLot` :42, `AssetTaxSummary` :51, `TaxSummary` :89, `LotMatch` :97). Regenerating
    alone changes nothing for the renderers; either `types.ts` gains the report types or the
    renderers are repointed at the generated ones, and that choice needs naming here.

#### 14. `backend_rust/src/report_csv.rs` (Create) — slice 3

*   **Type / Scope**: server-side CSV serialization of the report payload. Deliberately not
    under `src/api_routes/`, because the access gate's Rule A requires every file in that
    directory to import `crate::access` and a serializer has no business calling it.
*   **Proposed Changes**: one row per `ReportRow`, sell context repeated on sold-lot
    rows, the run context (strategy, threshold, requested range, `price_date_used` and
    `fx_rate_date_used` per asset, `price_source`) as columns, and money written
    verbatim from the `Decimal` values so no float is ever involved. **The column list,
    order and the summable-column disclosure are specified here** — this is the
    deliverable and the owner archives it. **Row 1 is always the header row; a leading `#`
    comment row is ruled out by evidence, not taste** — `detectColumns`
    (`frontend/src/utils/csvParser.ts:25`) normalizes each cell of row 1 against
    `FIELD_ALIASES`, so a `#` row maps every column to `null` and the import silently yields
    nothing. Caveats therefore ride as columns, as the predecessor already does. The column that
    totals is `lot_pnl`, separated by `row_type`; sell-level columns repeat per lot row and must
    not be summed, which is stated in the release note rather than in the file, because anything
    in the file's first row breaks the parser it is meant to warn. Formula-lead escaping on free-text cells and
    exponent-free numeric output, both re-implemented over `Decimal` rather than shared
    with `frontend/src/utils/sellPnlCsv.ts`, whose equivalents are module-private at
    `:55`, `:56` and `:62`. The BOM question disappears: the server emits no BOM and the
    browser does no post-processing, because the bytes are the response.

#### 15. `backend_rust/tests/report_csv_test.rs` (Create) — slice 3

*   **Type / Scope**: integration tests, hermetic.
*   **Proposed Changes**: dispatch the route with `format=csv` and assert on the bytes.
    The `lot_pnl` column sums to `AssetTotals.realized_in_window` for that asset,
    compared as decimal strings; formula characters escaped; exponent notation never
    emitted; nulls rendered as empty cells; every row kind present; and two dispatches
    over unchanged data produce byte-identical output, which is Goal 4 actually being
    testable. Plus the two constants: a seeded portfolio with cap+1 missing symbols asserts the list
    length equals the cap while `missing_prices_total` equals cap+1, and a report call given
    `Duration::ZERO` as its deadline trips after the first asset without waiting 20 s. This replaces
    the frontend builder test and its `toBeCloseTo(…, 9)`
    float-summing pattern in `sellPnlCsv.test.ts:184-194`.

#### 16. Deleted — no frontend numeric work for reports

The original plan modified `frontend/src/utils/decimal.ts` to add a string-preserving
path for report money. With the CSV produced server-side there is no frontend builder to
preserve strings for, so this file is untouched. The `normalizeTaxSummary` and
`normalizeSellPnl` coercion through `Number()` stays exactly where it is, serving the
existing screen.

#### 17. `frontend/src/App.tsx` (Modify) — slices 1, 4

*   **Type / Scope**: data fetching and top-level state.
*   **Proposed Changes**: hold the report payload separately from `taxSummary` so the
    normalized copy is never the source for anything; fetch the dated variant only when a
    range is chosen; surface the typed error body to the user naming missing symbols and
    pairs. The download is a link to the `format=csv` URL, not a fetch followed by
    `downloadCsv`, so the bytes the server produced reach the disk unchanged.

#### 18. `frontend/src/components/ReportControls.tsx` (Create) — slice 3

*   **Type / Scope**: date range selection.
*   **Proposed Changes**: two date inputs plus four quarter presets and a current-year
    preset — five presets, not four. The default is the current year **to date**, because a
    default of January 1 to December 31 is a future `to` for most of the year and the route
    rejects it. No calendar widget is added; the native `<input type="date">` picker remains
    available. Controls stay enabled for every access level, since the route requires only
    `Viewer`. The download control is an anchor to the `format=csv` URL built from the
    current selection. If the route fails with the elapsed-deadline 503 the UI says the
    report took too long and offers a retry.

#### 19-23. Moved to the statement document

Files 19 through 23 of the original list — `PortfolioStatement.tsx`, `print.css` and its
import, `PortfolioStatement.test.tsx` with the `handlers.ts` branch, the deleted
print-CSS grep gate, and `statement.smoke.mjs` with the `run.sh` parameterisation — are
specified in **`2026-11-09-portfolio-statement-print.md`**. Nothing in this document edits
those files. Two things this document owed them are settled there: the chrome selectors are
the real ones (`.sidebar`, `.header-row`, `.nav-menu`, `.nav-item` — the
`header.app-header` named in the original file 21 does not exist), and the page-count bound
is one page for the smoke's fixture rather than an unmeasured claim about large portfolios.

#### 24. Moved to the pricing-layer document

The single-sell export UI carries a footnote reading "at the latest available rate".
That sentence becomes false when the dated-FX fix lands, and it is corrected there,
not here.

#### 25. `docs/superpowers/plans/2026-11-09-tax-report.md` (Create) — all slices

*   **Type / Scope**: implementation plan, following the repo's existing convention.
*   **Proposed Changes**: the slice table expanded into ordered tasks with the file list
    above, plus a *Deviations* section for any sanctioned exception, matching the shape of
    the prior feature's plan.

### Files This Plan Must Add and Currently Omits

Each of these is forced by a change already in the list. A file list that cannot name where
its own decisions land is mis-cut.

| File | Why it is forced |
| :-- | :-- |
| `backend_rust/tests/analytics_test.rs` | Pins `original_qty == remaining_qty` at `:51-52` |
| `frontend/src/components/PortfolioDetail.tsx` | Renders the two lot columns from one value (`:322-323`, `:333-334`) |
| `frontend/src/test/components/PortfolioDetail.test.tsx` | Pins the buggy equality at `:184-185` |
| `frontend/src/types.ts` | The hand-written types every renderer actually uses; `api.d.ts` has zero importers |
| `frontend/package.json` | Required for any `e2e:statement` script |
| `frontend/src/main.tsx` | The only entry-import site for a stylesheet (`main.tsx:3`) |
| `docs/superpowers/reviews/2026-11-09-tax-report.md` | Decision and rejection record, following the convention in `docs/superpowers/reviews/2026-11-05-sell-pnl-breakdown.md` |
| `docs/superpowers/specs/2026-11-09-tax-report-and-statement-concepts.md` | The amended non-goal at its Non-Goals section still needs revisiting now the guard is gone |

### Verification Plan

*   **Compilation/Build**: `cargo build --release` and `cargo build` from `backend_rust/`;
    `npm run build` from `frontend/`.
*   **Unit Tests**: `cargo test` from `backend_rust/`, which now includes
    `tax_report_test.rs` and the prefix-replay engine tests; `npm test` from `frontend/`.
*   **Static Analysis & Linting**: `cargo clippy --all-targets` — **local only; CI does not
    run clippy**; `bash scripts/check_access_gate.sh`; `npm run lint`; `npm run typecheck`.
    In this workspace `frontend/node_modules` is absent and there is no chromium binary, so
    the frontend checks need a networked `npm ci` and the print smoke cannot run at all.
*   **Access gate**: `tests/isolation_test.rs` must cover the dated variant, since the
    grep-based script cannot see an access-level choice on an existing route. The gate's real
    constraints on a refactored `analytics.rs`: Rule B ends a handler at the first column-0
    `}` and requires a `require*` call before any `WHERE id` query; Rule C inspects the
    signature only up to the first `->`; a new file under `src/api_routes/` must import
    `crate::access` to satisfy Rule A.
*   **Reconciliation**: the three equalities inlined in file 8, asserted as exact decimals
    with no tolerance, under FIFO, LIFO and HYBRID.
*   **Byte reproducibility**: two `format=csv` dispatches over unchanged data produce
    identical bytes. This is Goal 4, and it is only testable because the file is server-side.
*   **Print**: owned by `2026-11-09-portfolio-statement-print.md`. Its smoke is a local
    step, not a gate — CI has no browser job and no CSS check today (issue #45).
*   **Manual, cannot be automated**: a real OIDC login and a real browser print preview. The
    login is the item `docs/auth-testing.md` lists as unverifiable in CI; the print preview is
    new to this document and is not listed there.
*   **Provider smoke**: `bash scripts/auth_smoke.sh` is unrelated; pricing changes are
    verified hermetically against seeded `historical_prices` rows, never against the live
    endpoint, so the suite has no network dependency.

--------------------------------------------------------------------------------

*Drafted with EGM*
