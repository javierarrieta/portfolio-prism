# An asset knows its instrument, and its prices belong to it

Branch `docs/pricing-identity-spec`, merged as #102 and released in `v0.1.0-M8`.

## What a user will notice

**An instrument can be recorded as an ISIN plus a venue.** The Add Asset form still takes a
symbol, but a create or edit may now carry the ISIN and the ISO 10383 MIC it trades on, and
`asset_pricing_identity` caches the provider symbol that pair resolved to. The venue is on the
wire now (`AssetOut.exchange`); the column itself is new in this release (`0007`).

**A lookup with several listings answers the list instead of guessing.** `IE00BK5BQT80` is
listed 179 times; the route used to fall through to Yahoo's first search hit and pre-fill it.
It now answers `200` with `symbol`, `name` and `asset_type` null and a `candidates` array, each
carrying the provider symbol and, where the provider's code names exactly one venue, its MIC.
The Add Asset form still has no picker, so it says a listing must be chosen and leaves the
fields empty rather than filling a guess; the import preview does have one.

**The import preview says what each row resolved to.** A CSV import asks
`POST /api/assets/resolve-identity` before it writes, shows the resolved symbol and the rule
(`human`, `isin+venue`, `isin-unique`), and offers the candidate list when the ISIN has several
listings. Only a MIC is sent on create — OpenFIGI's exchange code is refused, which is why the
picker had to carry one. Rows the provider could not answer are named as unverified, and the
import proceeds: a provider outage is not a reason to refuse a write.

**Correcting an identity does not keep the old instrument's prices.** A venue or ISIN edit
re-resolves the pair and, when the provider symbol changes, discards the closes cached under
the old one. A pair the provider cannot resolve clears the stored resolution too, and the
response says the asset is priced by its label now. Without that, a corrected asset would keep
serving the previous listing's history — permanently, for a report about a closed window.

**A newly imported asset's performance history is no longer a single zeroed point.** The
create-time priceability probe stores one row, for today; the series reader used to treat "the
newest row is fresh" as "the year is covered" and then price every earlier day at zero. The
reader that feeds the chart now requires the window's head as well, while the single-date
reader used by dated reports keeps the old rule.

**A closed position no longer demands a live price** — the sibling change, in
`docs/release-notes/2026-12-01-closed-positions-need-no-price.md`.

## What changed for the API

- **`POST /api/assets/resolve-identity` is new.** Up to 100 items per request; one outcome per
  item, in order, with the caller's own `client_ref`. Outcomes are `resolved`, `ambiguous`
  (with candidates), `no_universal_id`, `unknown_symbol`, `provider_down` and `rate_limited`; a
  provider failure is never a status for the batch. Errors: `422` over the cap, `400` for a
  venue this deployment cannot resolve (named by `client_ref`), `429` with `Retry-After` when
  the provider budget is spent, `500` when the identity table cannot be read.
- **The budget is per user and per process.** Ten requests a minute per user (burst ten),
  twenty process-wide, against OpenFIGI's anonymous ceiling of 25. The charge is the number of
  provider requests the *distinct* pairs need, taken after venue validation and dedupe; the
  same budget covers create, `PATCH`, `apply`'s re-ask and staging's pre-pass.
  `GET /api/assets/lookup` and the MCP `lookup_asset` tool are deliberately unmetered and
  draw on the ~5 requests/minute the 20 leaves under OpenFIGI's 25.
  `OPENFIGI_API_KEY` is optional — with it the adapter carries 100 jobs per request — and an
  empty value is treated as unset.
- **`GET /api/assets/lookup` changed shape.** `symbol`, `name` and `asset_type` are nullable
  and `candidates[]` is new; each candidate carries `provider_symbol`, `exch_code`, `mic` and
  `name`. An ambiguous ISIN is `200`; `404` when neither provider answered with a record —
  including when the fallback provider is down.
- **`PATCH /api/portfolios/<id>/assets/<id>` gains `isin` and `exchange`,** validated the way
  create validates them (`400` for a malformed ISIN or an unknown venue, `409` for a pair
  that collides with another asset in the portfolio — an unknown venue counts as a collision
  with any venue for that ISIN, deliberately). `symbol` stays out of the payload, so a
  rename is not expressible.
- **`AssetOut` carries `exchange`.** Additive, and `null` when the venue is unknown.
- **The backup bundle is `v2`.** `v2` adds `assets[].exchange` and nothing else — same
  nesting, same labels, same `prices[]`. `v1` is frozen by SHA-256 and restores unchanged with
  `exchange: null`. `prices[]` stays label-keyed, so the meaning of a bundle field did not
  move with the storage change.
- **Binary flags:** `--print-openapi` and `--print-backup-schema` now answer before any
  configuration, database or network; `--reresolve-identity` (dry run by default) fills
  identities for assets that predate the resolver, with `--apply` to write and `--force` to
  replace an automated row — never a `source='human'` one.

## The migration, and what it refuses

`0008` creates `asset_prices` (keyed by `asset_id`) and `fx_rates` (keyed by the currency pair)
and backfills them from `historical_prices`; `0009` drops `historical_prices`. `0008` does not
pick a winner when two spellings of one asset or pair disagree on a close: it **raises**,
naming the key, the date and every value it saw, and the migration rolls back. Agreement is
numeric, so `100` and `100.0` are one price. A row no asset claims is dropped, and the
pre-flight audit counts it before the drop makes the number unrecoverable.

`scripts/audit_price_keys.sh` is the pre-flight: it copies the database, applies `0008` to the
copy, and reports the migration's own verdict and row counts. It needs `psql`, `pg_dump`,
`pg_restore` and `sqlx` on `PATH` (with a client at least as new as the server) and a role
that can `CREATE DATABASE`; it runs against the database as it is **before** the deploy. Exit
`0` means the dry run ran — read `APPLY` or `REFUSE` in the output, because a refusal is a
completed report; exit `2` means it could not run (and it exits `2` after the deploy on
purpose).

## What did not change

- `assets.symbol` is still the user's label, and no migration normalises it.
- FX rates are still not in a bundle: they are global market data, re-fetched as reports ask.
- `assets.asset_type` is still unconstrained; no engine branches on it.
- Volatility, Sharpe and beta are still the constants `0.0`, `0.0` and `1.0`; the split did
  not touch the metrics engine's arithmetic beyond which series it reads.
- A restore still does not rebuild `asset_pricing_identity`. It carries `isin` and `exchange`,
  so the pair survives, but the derived symbol does not: run `--reresolve-identity --apply`
  after a restore if the charts matter. `--apply` also deletes the cached closes of any asset
  whose resolved symbol differs from its label, so on a restore that carried prices it
  discards them before refetching — keep the priced bundle until the refetch is confirmed,
  and check `asset_prices` for the affected assets afterwards.

## Deploy note

This release carries the only migration in the tree that drops a table. This deploy's ordered
procedure is §9 of `docs/superpowers/specs/2026-12-03-price-table-split-design.md` (Before /
Then / After / Rollback); the audit command and the re-resolve step are in
`docs/postgres-cutover.md` under *Migrations: what is actually true about them* and
*Re-resolving an existing database is not one of these*. The short version is in the
[`v0.1.0-M8`](https://github.com/javierarrieta/portfolio-prism/releases/tag/v0.1.0-M8)
release note. Two things belong here because they are easy to get wrong:

- Export every owner's bundle **with `include_prices=1`**, then restore a copy with
  **`apply_prices=true`** *and* `BACKUP_ALLOW_PRICE_RESTORE=1`, and require the restore's
  `prices_inserted` to be non-zero. Both flags are opt-in: a default export carries no prices,
  and a restore without `apply_prices` answers `200` and writes none — a check that passes on
  `200` alone recovers nothing.
- The rollback is a nuke (drop the database, deploy the previous image, restore the bundle),
  and a bundle is per-user. It is a rollback only while one user owns portfolios; the audit
  prints that count. Shared portfolios are
  [#103](https://github.com/javierarrieta/portfolio-prism/issues/103).

## Where the rest is written down

- `docs/superpowers/specs/2026-12-01-pricing-identity-design.md` — identity as ISIN + venue,
  the resolver, and the slice plan.
- `docs/superpowers/specs/2026-12-03-price-table-split-design.md` — the split, its five
  decisions and its rollback.
- `docs/superpowers/specs/2026-12-05-import-identity-resolution-design.md` — the import
  endpoint and its budget.
- `docs/release-notes/2026-12-03-lookup-returns-candidates.md` — the lookup change on its own.
