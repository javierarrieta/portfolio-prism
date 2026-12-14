# The tax report defaults to realized rows

Branch `feat/report-row-kinds`.

## What a user will notice

**The Tax Report tab no longer lists lots that are still open.** Its `Kind` column used to
carry `OPEN_LOT` rows — one per lot still holding quantity at the window's end, valued at
that date. Those are unrealized positions, and nothing about them is reportable in the
window: no tax regime taxes a gain that has not been realized. The screen now shows
`SOLD_LOT` and `UNMATCHED` only, and a checkbox labelled **Show open lots (unrealized)**
brings the rest back.

**The two figures that need a market price are now `null` on a realized-only report.**
`market_value` and `unrealized_at_end` are marks at the window's close. A selection that
excludes `OPEN_LOT` while something is open reports `null`, never a `0` it did not compute;
a position with nothing open reports a real `"0"` under every selection, because no close is
needed to know it is flat. The report never asks for a close it has no use for. `cost_basis`
stays a number — it is quantity times unit cost, not a price.

**So is the close provenance.** A report that resolved no close has nothing to name, so
`price_source`, `price_date_used` and the valuation-date `fx_rate_date_used` are `null` on
every asset and row of a realized-only report — not only on a flat position. The CSV leaves
those cells empty, and the tab hides its **Price as of** column along with the three
end-of-window figures. The realized figures themselves are unaffected: they are converted at
their own transaction dates.

**The CSV and the JSON changed the same way, from one place.** The row selection and the
price requirement are both decided in `build_tax_report`, so the table, the file and the API
answer the same report. The file gained no column; on a realized-only report the three
provenance columns (`price_source`, `price_date_used`, `fx_rate_date_used`) are empty cells,
and the two mark columns (`asset_market_value`, `asset_unrealized_at_end`) are empty for a
position that holds something open. A flat position prints `0` there under every selection,
because nothing was open to mark and no close was needed to know it.

**The selected kinds are echoed.** `ReportContext.kinds` records the selection the report
was answered under, and the OpenAPI schema says so. That matters because the default echo is
`["SOLD_LOT","UNMATCHED"]` whether or not an open position existed: the echo says what was
asked for, not what was held. Asking for `OPEN_LOT` (so the echo contains it) and getting no
open-lot rows is what proves the position was flat at the window's end.

## The new parameter

`GET /api/portfolios/<id>/tax-summary?from=&to=&kinds=` — comma-separated, from
`SOLD_LOT`, `OPEN_LOT` and `UNMATCHED`.

- **Absent means the realized pair** (`SOLD_LOT,UNMATCHED`). `UNMATCHED` stays in the
  default deliberately: a sale is a realized event even when no buy lot backs its quantity,
  and the row is the only record that part of a sale had no cost basis. It carries no money.
- **Tokens are matched case-insensitively and echoed canonically**, in
  `SOLD_LOT,OPEN_LOT,UNMATCHED` order, deduplicated. `kinds=OPEN_LOT,SOLD_LOT` and
  `kinds=sold_lot,open_lot` are one selection, so they produce one artifact.
- **Unknown tokens, empty entries and an empty value are a `422`** that names `kinds` and
  lists the three accepted values. Refused, not repaired: a caller who typed `sold` and
  silently got a narrower file would file it.
- **`kinds` without `from`/`to` is a `422`** naming both, for the same reason
  `format=csv` needs a window: the undated answer is the legacy summary, which has no row
  kinds to select.
- **It is not a boolean.** `include_open_lots=true` would have needed one more flag for
  every kind `RowKind` gains.

## What deliberately did not change

- **A selection that asks for no mark resolves no close.** `market_value` and
  `unrealized_at_end` are prices, so a selection without `OPEN_LOT` reports `null` for an open
  position — never a fabricated zero. `null` means "not asked for"; `"0"` still means
  "nothing open to mark", which is the one case a report can state without a close, under any
  selection, because a flat position needs no price to be known flat. `cost_basis` stays a
  number: remaining quantity times unit cost is arithmetic over recorded transactions.
- **A realized-only report over an open holding now answers without a price.** The order of
  events is deliberate: `OPEN_LOT` out of `kinds` means `resolve_close` is never called, so no
  close is looked up, and a cold **price** cache is no longer a `422`. The same window with
  `OPEN_LOT` in it still refuses when the close is missing — asking for the mark is asking for
  the price that produces it. This narrows the lookup, not the currency work: a holding whose
  currency differs from the portfolio base still needs its **FX** rates at its transaction
  dates to convert its realized figures. A missing pair is still a `422` whose
  `missing_rates` names it; an unreachable provider is still a `503` that reports what the
  provider answered, and names no pair. The portfolio rollup is `null` while any asset in it
  is unmarked, because a partial sum would understate the portfolio.
- **No realized or basis total is filtered with the rows.** `realized_in_window`,
  `realized_cumulative` and `cost_basis` are computed from the replay and never by re-adding
  rendered cells, so they are identical under every selection. What the screen shows does
  follow the selection: on a realized-only report the tab hides *Unrealized at end*,
  *Market value at end*, *Cost basis at end* and the **Price as of** column, because those
  invite exactly the reading the default exists to prevent or would be a heading over a
  column of em dashes. That decision reads the server's own `context.kinds` echo rather than
  counting rows.
- **The `Kind` column still prints the payload's token.** The CSV writes `SOLD_LOT`; a
  friendly label on screen would make the two surfaces disagree about the identity of the
  same row. If the tokens are the problem, the fix is a documented display mapping applied
  to both renderers, not a screen-only rename.
- **The undated route and the printed statement are untouched.** Both read the legacy
  summary shape, which never had row kinds.

## Gates

`cargo test` (all targets), the five static gate scripts, `check_migrations.sh`,
`check_sqlx_cache.sh`, `cargo sqlx prepare --check`, `cargo clippy --all-targets`,
`npm test` (43 files, 465 tests) and `npm run lint` all pass on this branch. The OpenAPI
document and `frontend/src/types/api.d.ts` are regenerated; the committed spec gains one
query parameter and one required `ReportContext.kinds` field.

## The tests that pin it

- `an_unasked_report_is_the_realized_kinds` — the default, with a non-zero market value on
  the open asset so the missing row is the selection and not a flat position.
- `kinds_selects_the_rows_and_echoes_a_canonical_selection` — lowercase, duplicated and
  unordered on the wire, one canonical echo.
- `selecting_kinds_moves_no_server_computed_total` — the same window with and without
  `OPEN_LOT` reports identical realized and basis figures, while the two marks are `null`
  under the realized selection and real numbers under the open-lot one.
- `a_realized_only_report_over_an_open_position_needs_no_close` — the seam itself: the same
  fixture and window that `a_window_ending_before_the_sale_still_refuses` 422s on now answers
  with no prices seeded at all, and the CSV agrees.
- `kinds_refuses_a_token_it_cannot_honour`, `kinds_without_a_window_is_a_422_that_names_kinds`
  — the refusals, each naming the parameter and the accepted values.
- `a_realized_only_foreign_holding_resolves_no_valuation_rate` — the FX half of the seam:
  a foreign holding with no seeded close answers with `fx_applied` true and both the mark and
  its rate date `null`, while asking for `OPEN_LOT` on the same fixture is a `422`.
- `tax_summary_tool_takes_the_same_row_selection_as_the_route` (`tests/mcp_mount_test.rs`) —
  the MCP tool answers the same selection and the same two refusals as the HTTP route.
- `the_default_file_is_the_realized_kinds` (`tests/report_csv_test.rs`) — the CSV.
- `ReportControls` / `AppReport` — the toggle drives the fetch **and** the download link in
  both directions, and the end-of-window figures and the close column appear only when the
  payload's `kinds` include `OPEN_LOT`. That is a decision about the selection, not about the
  rows: a flat position asked for that way still shows the figures (`"0"` is a real mark).
