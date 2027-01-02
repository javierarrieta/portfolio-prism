# Backup bundle schema versions

`GET /api/backup/export` produces a JSON bundle; `POST /api/backup/restore`
consumes one. This directory is the record of what each version of that format
means, and it holds the **structural** definition of each version: field names,
types, nullability, `required`, and the two `enum` sets named below. The
`vN.json` file for the **current** version is generated from the Rust structs in
`backend_rust/src/backup/mod.rs` by
`cargo run --bin backend_rust -- --print-backup-schema`, and CI diffs the result,
so the committed file that disagrees with the *structs* fails the build. A
**released** version stops being generated: its file is pinned by SHA-256 in
`backend_rust/src/backup/schema.rs`, because regenerating it from today's structs
would rewrite history rather than describe it.

## What validates, and what does not

**The normative validator is `collect()` in `backend_rust/src/backup/mod.rs`.** It
is hand-written, it runs on every `preview` and every `restore`, and it is the only
thing that decides whether a bundle is accepted. Nothing at runtime reads a `vN.json`
file: there is no JSON-Schema validator in the dependency path, and the runtime
never reads a `vN.json` — the `include_str!` of `v3.json` is the drift-guard test
in `backend_rust/src/backup/schema.rs` that compares the committed bytes with what
this build prints, while the `include_bytes!` calls for `v1.json` and `v2.json` are
SHA-256 pins for released artifacts. A `vN.json` therefore cannot disagree with the
*shape* of the structs
and cannot disagree with the two *enumerations* — and is otherwise free to disagree
with the rules, which is why the rules are listed here rather than only there.

The rules `collect()` enforces that the artifact **cannot express**, each with where
it lives:

- **Currency codes are three characters** — `portfolios[].currency`,
  `portfolios[].base_currency`, `assets[].currency`. No `pattern` in the artifact
  says so.
- **Transaction dates fall inside 1900-01-01 to 2100-01-01**, the window
  `create_transaction` already enforces. The artifact says `type: string` and nothing
  more about the range.
- **Names and symbols must not be blank** — `portfolios[].name`, `assets[].name`,
  `assets[].symbol`, `prices[].symbol` are rejected when empty or whitespace. The
  artifact requires the *key*, not a non-empty value.
- **`ref` labels are unique bundle-wide** — portfolio refs and asset refs share one
  namespace, so two rows may not claim one label, and an asset ref may not equal a
  portfolio ref. JSON Schema has no way to say "unique across this array and that
  one".
- **A SPLIT must have a positive quantity and a positive price**, mirroring the
  ordinary write path (`api_routes/transactions.rs`). `"0"` is a perfectly valid
  `"type": "string"`.
- **At most one SPLIT per asset per UTC calendar day.** `uq_split_asset_date` is a
  partial unique index on `(asset_id, (date AT TIME ZONE 'UTC')::date)` restricted to
  `type = 'SPLIT'`, and it is the only thing that stops two splits landing on one asset
  on one day — the bug it was written for (#50). `collect()` refuses the second row so
  that `preview` and `restore` give the same answer: without the check the bundle
  previews clean and the restore raises `23505`, which arrives as a `500` for a row the
  caller wrote. JSON Schema cannot see a duplicate *within* an array, let alone one that
  depends on how a timestamp is bucketed.
- **An ISIN, when present, must be a valid ISIN** — twelve characters, mod-10 check
  digit (`api_routes::lookup::is_valid_isin`).
- **An `exchange`, when present, must be an uppercase ISO 10383 MIC this build knows**
  (`services::identity::validate_mic`) — the same vocabulary the create-asset route
  uses, and the same spelling `assets.exchange`'s `CHECK (exchange = upper(exchange))`
  stores. A lowercase or unknown value is refused by path, so a hand-edited bundle is a
  `422` instead of a `500` from the constraint.
- **Row and byte ceilings** — `MAX_BUNDLE_ROWS` (portfolios + assets + transactions
  + prices) and `MAX_BUNDLE_BYTES`, enforced on export, on preview and on restore.
  No JSON-Schema keyword describes a count of rows across nested arrays.
- **`format` must equal `portfolio-prism-backup` and `schema_version` must be in
  `ACCEPTED_VERSIONS`.** The artifact types both; the accepted set lives in the
  constant, and a bundle outside it is refused before field validation runs.

The two exceptions, and the only enumerations the artifact carries: **the asset-type
set (`KNOWN_ASSET_TYPES`) and the transaction-type set (`KNOWN_TRANSACTION_TYPES`)**
appear as `"enum"` on `assets[].asset_type` and `transactions[].type`. They are
generated from the same constants `collect()` compares against — `schema_with`, not a
second list — and
`the_artifact_enumerates_the_two_type_fields_from_the_validating_constants` fails if
the two ever part company. Everything else above is prose in this file and code in
`collect()`; a `vN.json` that omits it is not stale.

## Policy

- **What validates never changes for a released `vN`.** The rule protects the
  semantics of `collect()` and the meaning of `schema_version`, not the bytes of any
  file: a bundle that validated against `vN` the day it shipped must validate against
  `vN` for as long as `ACCEPTED_VERSIONS` lists it, because `schema_version` is the
  only claim a backup that is already written makes about its own shape.
- **Anything that changes what validates needs `vN+1.json` and a `vN -> vN+1`
  upgrader** in `backend_rust/src/backup/mod.rs` (`upgrade_to_current`, dispatched by
  `parse_and_validate`). The test is whether a bundle
  that was valid under `vN` would validate differently under the edited rule — and
  the rule may live in `collect()` rather than in the artifact: a field added to or
  removed from the format, a field renamed, a changed type or `required` set, a
  `pattern`, `format` or `enum` tightened or loosened, a rule added or dropped in
  `collect()` (a currency rule, a date window, a ceiling), or a field whose meaning
  changes while its name does not.
- Two things sit outside that rule, and neither loosens it. A JSON Schema
  `description` is an annotation, so correcting prose in a committed artifact changes
  no validation outcome — which is why the drift guard in
  `backend_rust/src/backup/schema.rs` compares the file for the current version rather
  than freezing it. And while a version is unreleased, living only on the branch that
  introduces it, its artifact is still a working document and editing it is ordinary
  development. In both cases the invariant that matters is: **byte-identical for the
  current version, hash-pinned for released ones** — the generated file must equal what
  this build prints, and a released file must never change at all.
- The build declares the versions it accepts in
  `backend_rust::backup::ACCEPTED_VERSIONS`. A bundle whose `schema_version` is
  outside that set is refused with a `422` naming the accepted versions, and
  nothing is written.
- **A released version is never dropped from `ACCEPTED_VERSIONS`.** Removing a
  version makes every backup already written in that format unrestorable, with no
  way for its owner to recover it, so the set only ever grows: a new format
  appends `vN+1` and ships the upgrader, and `vN` keeps being accepted. The
  `vN.json` file stays in this directory forever either way; it is history.
  `accepted_versions_are_exactly_v1_v2_and_v3` in `backend_rust/src/backup/mod.rs` is the
  tripwire that fails if a released version is removed.

## Versions

### v1 — `v1.json`

Introduced 2026-11-13 with the backup feature. Accepted by every build since. Frozen
when `v2` shipped: `v1.json` is no longer generated, and
`the_frozen_v1_schema_is_unchanged` in `backend_rust/src/backup/schema.rs` pins its
bytes by SHA-256.

- Nested structure: `portfolios[]` → `assets[]` → `transactions[]`. Only
  `portfolios` has an `owner_id` in the database, so nesting is what makes
  ownership structural.
- `ref` labels (`p1`, `a1`) are bundle-local, share one namespace across portfolios
  and assets, and are never database ids.
- Decimals (`quantity`, `price`, `fee`, `close_price`) are strings. They are plain
  `String` fields on the structs, which is why the artifact says `"type": "string"`
  — there is no `rust_decimal`/`NaiveDate` schema override anywhere in the build, and
  none is needed: the format never carries those Rust types, only their text.
- `transactions[].date` is an RFC 3339 UTC datetime; `prices[].date` is
  `YYYY-MM-DD`. The two differ because the columns differ, and normalising them
  would mean rewriting stored data. The artifact's `prices[].date` description also names
  `models::HistoricalPrice`, a struct deleted with the price-table split; `v1.json` is frozen
  and hash-pinned, so the dangling reference stays and this sentence is where it is explained.
- `prices[]` is optional. A row's `symbol` is the asset's **label** (not a database id and
  not necessarily the provider spelling), and restore writes it to every restored asset
  holding that label — the closes are the caller's own `asset_prices` rows, not shared
  market data. Restoring it is disabled unless the server sets
  `BACKUP_ALLOW_PRICE_RESTORE=true`. (This sentence is deliberately here rather than in the
  frozen `v1.json`: the field's *meaning* changed in the price-table split, and the artifact
  is a released document that no longer describes it.)
- Unknown fields are rejected, not ignored.
- `assets[].asset_type` and `transactions[].type` are enumerated, and the sets are
  the application's own vocabulary — `STOCK`, `CRYPTO`, `ETF`, `MUTUAL_FUND` and
  `BUY`, `SELL`, `SPLIT`. Every other rule is in *What validates, and what does not*
  above.

### v2 — `v2.json`

Introduced with the asset-identity work. `v2` adds exactly one field to `v1`.
It is now a released artifact: `v2.json` is no longer generated, and
`the_frozen_v2_schema_is_unchanged` pins its SHA-256 in `backend_rust/src/backup/schema.rs`.

- `assets[].exchange` — an ISO 10383 MIC (the venue a security trades on),
  uppercase, or `null`. It is `Option<String>`, so it is **not** in `required` and a
  `v1` bundle stays valid: the `v1 -> v2` upgrader moves nothing, because a `v1` file
  had no venue to carry, and `null` is exactly what "the venue is not known" means in
  `v2`. The upgrade is dispatched from `parse_and_validate` anyway, so the first real
  upgrade has a seam to land in.

Everything else about `v2` is `v1`: same nesting, same `ref` labels, same decimal
and date spellings, same optional `prices[]`, same `deny_unknown_fields`, same two
enumerations. A `v1` bundle restores unchanged and gets `exchange: null` on every
asset; that is the whole of what the version bump means.

The bundle does not carry `asset_pricing_identity`. That cache is derived and disposable
(`2026-12-01-pricing-identity-design.md` D6), and the price path falls back to the label when
a row is absent, so a restored asset is priced by its label until `--reresolve-identity`
writes one. A `replace` preview says that its delete takes the cache with it; a `copy`
restore creates assets without one and says nothing, which is why the runbook names the
re-resolve step.

One deliberate loosening rides with the new field: a file tagged `schema_version: 1`
that nevertheless carries `assets[].exchange` now restores **with** that venue. Under the
`v1` structs it was an unknown field — `additionalProperties: false` in the artifact,
`deny_unknown_fields` in the deserialiser — and would have been refused outright.
Nothing becomes unrestorable, because the direction is acceptance; but the tag is no
longer a check on which fields are present, and the Policy section should not be read as
if it were. `collect()` is the only thing that decides what validates, and it does not
branch on the version.

### v3 — `v3.json`

Current. `v3` adds a required `transactions[].provenance_portfolio_ref` to every
transaction. It must exactly match a `BundlePortfolio.bundle_ref` in the same bundle;
an empty, unknown, or asset ref is a validation error. Export computes the transitive
provenance closure in the same `REPEATABLE READ` snapshot as the bundle. A referenced
caller-owned portfolio missing from the selection is a `422` naming all missing IDs;
a missing or unowned referenced portfolio is a `404`. No provenance-only portfolio is
emitted.

Restore inserts all portfolios first, maps each bundle ref to its newly allocated
database ID, and uses that map for transaction provenance. Thus cross-portfolio
provenance survives both copy and replace restores. For `v1` and `v2` input, the
upgrader assigns each transaction the containing portfolio's ref and reports schema
version `3`; this is the only origin available in those older files. `v1.json` and
`v2.json` remain frozen, SHA-256-pinned released artifacts.

## Regenerating

```bash
cd backend_rust
cargo run --bin backend_rust -- --print-backup-schema > ../docs/backup-schema/v3.json
```

That command prints the **current** version. It must not be pointed at `v1.json` or
`v2.json`: both are released artifacts, pinned by SHA-256 in
`backend_rust/src/backup/schema.rs`, and regenerating either from today's structs would
replace history with a newer shape under an old version name.
