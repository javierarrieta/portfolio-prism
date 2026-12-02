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

**An asset whose only transaction in the window is a SPLIT** now produces an `asset_totals`
entry of zeros and no rows, instead of demanding a close for a position that has no lots.
Same-currency holdings only: a foreign one still needs its pair covered at the split's date.

**What still refuses, and why it can look flaky:**

- A window ending *before* the sale. There the position is open and genuinely needs a mark,
  so the same holding produces a report for a later window and a `422` for an earlier one.
  The message does not say the window is the variable.
- A foreign holding whose currency pair has no close near one of its **transaction dates**.
  The refusal names whichever lookup failed: the symbol (`missing_prices`) when its own
  close could not be resolved, the pair (`missing_rates`) when it could. One gap, two
  spellings, depending on whether the symbol's price happened to be available — the
  outcome is the same 422 either way.

## What did not change

No migration, no configuration, no change to the undated route or to the performance
series. `AssetTotals` — the `asset_totals` array — gains no field; three existing fields
become nullable in a state where they previously carried a value that priced nothing.
