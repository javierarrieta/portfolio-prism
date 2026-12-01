# A closed position must not need a live price

- **Date:** 2026-12-01
- **Status:** Spec, first draft. Not reviewed, not approved for implementation.
- **Symptom:** a dated tax report refuses to produce, listing `No price for GTQ1`
  (`frontend/src/components/ReportControls.tsx:91`), for a holding that was sold years
  before the report window and has no open position in it.
- **Related:** `2026-12-01-pricing-identity-design.md` §15 traced this from that document's
  motivating example. This spec fixes it. That spec is separate work and is **not** a
  prerequisite: nothing here depends on ISIN resolution, a venue, or a schema change.
- **Implementation plan:** not yet written.

Claims marked *measured* were run 2026-12-01 against the code at `a4af2e1`, the live row, or
the public providers.

## 1. The failure, step by step

The live case: one asset, bought and **sold on 2022-02-04**, on a listing Yahoo no longer
knows (the issuer was delisted in 2023 — `GTQ1`, ISIN `ES0143416115`). Asset currency `EUR`,
portfolio base currency `EUR` — checked against the live row.

1. The buys and sells are in `transactions`. The asset row never goes away: position is
   derived from transactions and `assets` has no closed or active flag.
2. The dated report iterates every asset with **any** transaction at or before the window
   end — `in_scope`, `analytics.rs:952`. A position closed years ago satisfies that.
3. It then demands a close at or before the window end: `analytics.rs:985`,
   `resolve_close` at `:852`. The database read is a **narrow** window,
   `[to − FX_LOOKBACK_DAYS, to]` (`:860-864`), so cached history from the years the security
   was live does not satisfy it. The provider is asked. The provider has never heard of the
   symbol.
4. `CloseFailure::NoData` → `missing.add_price(&asset.symbol)` (`:988`) → the report is
   refused and the UI prints `No price for GTQ1`.

**And the close it demands is never used.** `replay_at` spends `current_price` on exactly
two things: `market_value` and `unrealized_gain_loss`, and only for lots with
`lot.qty > 0` (`tax_engine.rs:975-999`). Realized P&L comes from `replay()`, whose own doc
comment reads *"Takes no current price — realized P&L needs none"* (`tax_engine.rs:1006-1008`).
A flat position has no open lot, so the missing close could not have changed a single figure
on the report.

The undated paths carry the same defect with a softer symptom: `analytics.rs:187-194` logs
`WARN: no price for …` and substitutes zero, and `stats_engine.rs:198` does it again. Zero
is the right value for a flat asset, so no number is wrong — but every portfolio open pays a
doomed provider call for a security that no longer exists.

## 2. The defect in one sentence

**A closed position is required to have a live market price, and the price it demands would
not have changed any number on the report.**

## 3. Non-goals

- Delisted-security handling for positions that are genuinely **open** — a manual final
  value, a "delisted" state, a way to close a position without a sell. That is a real gap
  and a separate product decision; it is not this bug, because this position was sold.
- Asset identity, ISIN resolution, venues, provider symbols. Separate spec.
- The two divergent currency suffix tables. Separate, and not implicated here: the live row
  is `EUR` in a `EUR` portfolio, so `fx_applied` is false (`analytics.rs:945`) and no rate
  is ever fetched for this asset. That is corroborating evidence, not a coincidence — it is
  why the failure named `missing_prices` and not `missing_rates`.
- Any schema change. See §5: the response shape already represents this case.

## 4. The rule

> **If nothing is open at the window end, no close is obtained and none is required.**

The hard part is "open", and the naive answer — sum the signed transaction quantities — is
wrong on its face, because a `SPLIT` is a ratio multiplier applied to open lots
(`tax_engine.rs:771-782`), not a quantity. The rule must agree with the engine's own lot
machinery, or the report will skip a price for a position the engine still thinks is open,
which is a silent zero where a number belongs.

### 4.1 Why a running total nonetheless agrees

`replay()`'s quantity arithmetic is independent of prices, FX rates, and strategy:

- **BUY** pushes a lot with `qty = tx_qty` (`tax_engine.rs:665-679`).
- **SELL** consumes `matched_qty = qty_to_sell.min(lot.qty)` from eligible lots and stops
  when `qty_to_sell` is exhausted (`:725-730`). Consumption is capped at what exists, so an
  over-sell drains the lots and leaves the remainder unmatched; it never makes a lot
  negative.
- **SPLIT** multiplies **every** lot's `qty` by `ratio = tx_qty / tx_price`, guarded on both
  being `> 0` (`:771-782`). Multiplying every element multiplies the sum.
- **Strategy is irrelevant to the total.** FIFO, LIFO and HYBRID only reorder
  `eligible_indices` (`:694-720`); HYBRID partitions and concatenates the same set. The
  quantity consumed is `min(qty_to_sell, total eligible)` either way. So one predicate serves
  all three strategies.
- **Order must match exactly.** `sorted_transactions` (`:624-631`) sorts by date and puts
  `SPLIT` ahead of a same-day buy or sell. The predicate must use the same sort, or a
  same-day split-then-sell disagrees with the engine.

Therefore: a running total that adds BUY, subtracts SELL, and multiplies by the split ratio
is **zero-or-negative exactly when the engine has no open lot**. The over-sell case is the
only divergence — the engine floors at zero, the total goes negative — and both sides answer
"nothing open", which is the only question being asked.

This is an argument the tests must pin, not prose to trust. §7 makes it a test.

### 4.2 The predicate

```rust
// tax_engine.rs, next to sorted_transactions. Pure: no pool, no pricing, no FX.
/// Total quantity still open at `end`, computed with the same order and the same split
/// semantics as `replay()`. Zero or negative means no lot has quantity left, which is the
/// only condition under which `replay_at` cannot use a close. Strategy-independent:
/// FIFO/LIFO/HYBRID reorder consumption, they do not change its total.
pub fn open_quantity_at(transactions: &[Transaction], end: NaiveDate) -> Decimal
```

## 5. What the report shows instead

Nothing new. `AssetTotals` already carries `price_date_used: Option<NaiveDate>` and
`price_source: Option<PriceSource>`, documented as *"Null when the asset has no transaction
at or before the window end, so no close was needed"* (`schemas.rs:427-431`), and
`AssetTotals::empty` (`:656-673`) already builds that row.

A flat asset produces the same shape with **realized figures filled in**: `market_value` 0,
`unrealized_at_end` 0, `price_date_used` null, `price_source` null. The doc comment widens
from "no transaction at or before the window end" to "no open position at the window end".

No `AssetTotals` field changes, so `openapi.json`, `api.d.ts` and the frontend types are
untouched. The frontend already renders a null close for the `!in_scope` case; the flat case
arrives identically. **Do not fabricate a zero close.** A row that says "priced at 0.00 from
the database" is a lie; a row that says "no close needed" is the truth.

## 6. Changes

Two, and both are needed. They compose; neither alone is sufficient.

**(a) `replay_at` builds lots before it spends a price.** Move the `Self::replay(...)` call
(`tax_engine.rs:964`) above the `current_price_base` block (`:944-962`), and return early
when no lot has quantity:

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

This is what makes a caller-supplied zero harmless, and it removes a second doomed call the
first draft of this analysis missed: `current_price_base` converts the close at the
valuation date's FX rate (`:944-960`), so a flat asset in a foreign currency would fetch a
**rate** for a position worth nothing — and a missing rate fails the report the same way a
missing price does.

**(b) The report asks the predicate before it asks the provider.** At `analytics.rs:985`,
when `open_quantity_at(txs, window.to) <= 0`, pass `Decimal::ZERO` as `current_price` and
skip `resolve_close` entirely. Realized figures come from `replay_at` as before; (a)
guarantees the zero is never read.

**(c) The undated paths use the same predicate.** `analytics.rs:187` and `stats_engine.rs:198`
skip `get_price` when nothing is open. No figure changes — zero was already the value — but a
portfolio with a dead holding stops paying a provider round trip and a WARN line on every
open.

## 7. Verification

- **Unit tests for `open_quantity_at`, no database:** plain buy/sell; full close-out → 0;
  over-sell → negative, not zero; split then partial sell; reverse split; **split and sell on
  the same date** (the sort rule in `:626`); a buy dated after the window end (excluded);
  a sell dated after the window end (excluded).
- **The equivalence test — the one that makes §4.1 a fact rather than a claim.** For every
  fixture the engine tests already use, assert
  `open_quantity_at(txs, end) > 0` **iff** `replay()` yields a lot with `qty > 0`, across
  FIFO, LIFO and HYBRID. If the predicate and the engine ever drift, this fails; without it,
  the predicate is a guess with a doc comment.
- **The regression test for this bug:** a portfolio with a buy and a sell, and a pricing
  service that returns `PricingError::NoData` for that symbol. Assert the report **succeeds**,
  carries the realized figure, and reports `price_source: null`. Before the change this is a
  refused report; after it, a document. `src/test_provider.rs` is the seam.
- **The FX variant of that test:** same shape, foreign-currency asset, no rate available.
  Proves change (a) — a flat position must not need a rate either.
- All eleven backend gates from `AGENTS.md`. No migration, so no `.sqlx` regeneration and no
  `check_migrations.sh` change.

## 8. Risks

- **The predicate drifts from the engine.** This is the only dangerous failure mode, and it
  fails in the bad direction: a position the engine considers open would be marked at zero
  with no error. The equivalence test in §7 is the mitigation; do not land (b) without it.
- **A position that is open but has no price still fails the report.** Correctly — an open
  position genuinely needs a mark. That is the delisted-security gap in §3, and this change
  deliberately leaves it in place rather than papering over it with a zero.
- **`Decimal` rounding on a long split chain** could leave `open_quantity_at` at a tiny
  positive residue where the engine floors to zero. The engine's own filter is
  `qty > Decimal::ZERO`, so both sides would agree the position is open; the predicate must
  use the identical comparison, not an epsilon.

## 9. Landing order

One reviewable change:

1. `open_quantity_at` plus its unit tests and the equivalence test. Dead code on landing.
2. Change (a) inside `replay_at`, plus the FX regression test.
3. Change (b) at the report call site, plus the `NoData` regression test. This is where
   `No price for GTQ1` stops.
4. Change (c), the undated paths.
