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
`market_value` and `unrealized_at_end` are marks at the window's close, so they exist only
when `OPEN_LOT` was asked for; otherwise they are absent rather than `0`, and the report
never asks a provider for a price it has no use for. `cost_basis` stays a number — it is
quantity times unit cost, not a price.

**The CSV and the JSON changed the same way, from one place.** The row selection and the
price requirement are both decided in `build_tax_report`, so the table, the file and the API
answer the same report. The file gained no column; the two mark columns are empty cells when
the mark was not asked for.

**The selected kinds are echoed.** `ReportContext.kinds` carries the row kinds the report
was answered with, and the OpenAPI schema says so. A file with no open-lot rows can now be
told from a report about a position that was flat at the window's end: the first says
`["SOLD_LOT","UNMATCHED"]`, the second says the same thing about a portfolio with nothing
open. Before this, both looked identical.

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
  `unrealized_at_end` are prices, so they are `null` unless `OPEN_LOT` was asked for — never a
  fabricated zero. `null` means "not asked for"; `"0"` still means "nothing open to mark",
  which is the one case a report can state without a close. `cost_basis` stays a number:
  remaining quantity times unit cost is arithmetic over recorded transactions.
- **A realized-only report over an open holding now answers, with no price at all.** The
  order of events is deliberate: `OPEN_LOT` out of `kinds` means `resolve_close` is never
  called, so a provider is never asked, and a cold cache is no longer a `422`. The same
  window with `OPEN_LOT` in it still refuses when the close is missing — asking for the mark
  is asking for the price that produces it. The portfolio rollup is `null` while any asset in
  it is unmarked, because a partial sum would understate the portfolio.
- **No realized or basis total is filtered with the rows.** `realized_in_window`,
  `realized_cumulative` and `cost_basis` are computed from the replay and never by re-adding
  rendered cells, so they are identical under every selection. What the screen shows does
  follow the selection: on a realized-only report the tab hides *Unrealized at end*,
  *Market value at end* and *Cost basis at end*, because those invite exactly the reading the
  default exists to prevent. That decision reads the server's own `context.kinds` echo rather
  than counting rows.
- **The `Kind` column still prints the payload's token.** The CSV writes `SOLD_LOT`; a
  friendly label on screen would make the two surfaces disagree about the identity of the
  same row. If the tokens are the problem, the fix is a documented display mapping applied
  to both renderers, not a screen-only rename.
- **The undated route and the printed statement are untouched.** Both read the legacy
  summary shape, which never had row kinds.

## Gates

`cargo test` (all targets), the five static gate scripts, `check_migrations.sh`,
`check_sqlx_cache.sh`, `cargo sqlx prepare --check`, `cargo clippy --all-targets`,
`npm test` (43 files, 462 tests) and `npm run lint` all pass on this branch. The OpenAPI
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
- `the_default_file_is_the_realized_kinds` (`tests/report_csv_test.rs`) — the CSV.
- `ReportControls` / `AppReport` — the toggle drives the fetch **and** the download link, and
  the end-of-window figures appear only when the payload says it carries open lots.
