# Goldfish review — `docs/superpowers/specs/2026-12-01-pricing-identity-design.md`

**Round 1 of 5.** Target: full file, lines 1–423. Repo root: `/home/coder/wt-pp-pricing-identity`.

| Reviewer | Standard | Status | Blocker | Major | Nit |
| --- | --- | --- | --- | --- | --- |
| `design_critic` | feature-spec | completed | 4 | 10 | 5 |
| `codebase_details` | feature-spec | completed | 2 | 10 | 6 |
| `structural` | feature-spec | completed | 0 | 8 | 7 |
| `implementation_readiness` | impl-readiness | completed | 6 | 15 | 2 |
| `zoom_out` | zoom-out | completed | 4 | 9 | 5 |

No reviewer failed or was recorded *not run*. **Round 1 is not clean.**

**Elephant verdict: the spec is not implementable as written, and most of the damage is in
one place — §4's DDL and §13's stage order.** Fourteen findings converged across two or
more independent reviewers; every one I spot-checked in the code held. Three of my own
citations are wrong, one of them cites a review item that was closed on 2026-11-09.

Verification of the contested claims (I checked these myself rather than adjudicate on
assertion):

| Claim | Verdict |
| --- | --- |
| `assets.id` is `BIGINT` (`0001_init.sql:50`) | **confirmed** — my `INTEGER` FK columns are fatal |
| `fx_symbol("EUR","USD") == "EURUSD=X"` = 8 chars (`currency_service.rs:1807`) | **confirmed** — my `length(symbol) = 9` matches nothing |
| `schemas::PriceSource` already exists (`schemas.rs:351`, used `analytics.rs:868,873`) | **confirmed** — name collision |
| `foreign_keys_test.rs:100` pins "exactly six FKs and none cascades" | **confirmed** — my CASCADE breaks a test that exists to forbid it |
| `check_migrations.sh:366-371` pins `historical_prices` columns (+`:12` the ON CONFLICT target) | **confirmed** — dropping the table fails CI |
| `WriteError::IsinExists` → 409 (`services/error.rs:19,40`) | **confirmed** — contradicts D1's `isin + venue` identity |
| `detectCurrencyFromSymbol` in `PortfolioDetail.tsx:25`, used at `:501` | **confirmed** — a second, divergent guess table I never mentioned |
| `CsvImportModal.tsx:235` field list | **confirmed correct** (design_critic's N5 was wrong; codebase_details was right) |
| `lookup.rs` pick rule | my range `117-120` misses `:121`, which holds `records.first()` |
| `backup/mod.rs:74-76` | quoted sentence is `:73-75`; `:76` is the field |
| `services/assets.rs:94-98` | block is `:95-99` |
| Review record open item #1 | it says "no backend test", was **Discharged 2026-11-09** by `fx_pricing_test.rs`, and never mentioned a seam |

---

## Category B — CONTEST: design decisions only you can make

These are not defects in the prose. Each changes what gets built. I have stated a
recommendation on each; none is applied until you choose.

### CF-B1 — Re-order the stages: the risky work is first and the fix is third
*`zoom_out` B2, `implementation_readiness` (stage independence), `design_critic` (implicit)*

§13 stage 1 is, by my own words, "the only stage that touches the live schema" and it
carries the `DROP TABLE`, the FX backfill judgement, the `.sqlx` regeneration, the restore
remap and the new CASCADE semantics — and delivers nothing. `GTQ1` starts pricing in stage
3. Stages 2+3 do **not** need the table split: `get_price`/`get_historical_prices` take a
string, so feeding them the *resolved* provider symbol fixes the live bug against
`historical_prices` exactly as it stands.

**Recommend:** Slice 1 = `assets.exchange` + resolver + `asset_pricing_identity` + switch
the call sites to the resolved symbol + currency from the quote envelope. Nothing dropped,
no restore path moves, no CASCADE semantics change, `GTQ1` prices. Slice 2 = import
columns and picker. Slice 3 = the price-table split as its own spec. One coupling to
record: if the split lands after slice 1, its backfill must join on
`asset_pricing_identity.provider_symbol` too, because prices written after slice 1 are
keyed by `SWDA.DE`, not `GTQ1`.

### CF-B2 — Narrow the trait: `price()` re-cuts a seam this repo deliberately chose not to cut
*`zoom_out` M3, `implementation_readiness` (trait blockers), `design_critic` M3*

`src/test_provider.rs` is a loopback stand-in for the Yahoo chart path, injected via
`base_url` and enforced by `check_pricing_seam.sh`. Its header states the house position
outright: *"A socket rather than a trait mock, deliberately… A trait mock would bypass URL
building and response parsing, which is the code that actually failed."* My `price()`
method contradicts a documented, tested, CI-enforced decision without arguing against it.
Separately the trait as written has no `async`, no `Result`, no window method, no FX
method, no splits method, no DB write-back contract, takes one ISIN while §5.3 demands
batching, and collides with the existing `schemas::PriceSource`.

**Recommend:** the trait covers **resolution only** (`resolve_many(isins, mics)`), which
genuinely has no seam today (`lookup.rs:88` hardcodes the OpenFIGI URL). Pricing stays on
the existing socket. Rename to avoid the collision — `IdentityResolver`.

### CF-B3 — Drop the `eodhd` adapter
*`zoom_out` M2*

§1 proves EODHD is dead in this deployment (no key anywhere in `k8s-titan/apply/`). A third
adapter for a provider with no credential is a speculative interface, and it makes the
`provider` dimension of my PK look designed for something that does not exist.

**Recommend:** ship `openfigi` + `yahoo`. The trait earns a third impl when a key exists.

### CF-B4 — MIC vs the venue vocabulary the system actually speaks
*`zoom_out` M4, `design_critic` M4*

ISO 10383 buys a canonical label plus a generator plus a staleness risk, in exchange for
one hop both adapters could absorb. And §5.2's "regenerated from OpenFIGI's exchange list"
is rate-limited by my own numbers — that endpoint is `/filter`, 5/min anonymous.

**Recommend:** keep MIC as the stored form (it is the right principle and the CSV column
will carry what the statement says), but drop the generator: a hand-checked table of a
dozen or two venues with a unit test is less machinery than a generator plus staleness.
Reject an unknown MIC at the write boundary rather than storing it.

### CF-B5 — Does `exchange` round-trip through the backup?
*`design_critic` B4, `implementation_readiness` (bundle blocker)*

`BundleAsset` has no `exchange`, and unknown fields are rejected — so today a restore
silently drops every venue, and §10's rollout *is* "drop and reimport". If I add the
field, `docs/backup-schema/README.md`'s versioning policy makes that a v2, and §12's "no
new bundle version" collapses.

**Recommend:** add `exchange` to `BundleAsset` and take the v2 bump with an upgrader. A
venue that does not survive the documented recovery path is not an identity.

### CF-B6 — D1's identity is contradicted by the constraints that exist
*`zoom_out` B1, `design_critic` M4*

`services/assets.rs:80-91` refuses any asset whose ISIN already exists in the portfolio,
so two listings of one fund cannot be stored — which D1 requires. And
`uq_assets_portfolio_symbol` still makes `symbol` the portfolio-unique key, so "`symbol`
is a label, printed, never queried" is false while a uniqueness index is on it.

**Recommend:** relax the ISIN check to `(isin, exchange)`, decide explicitly whether
`uq_assets_portfolio_symbol` stays (my lean: it stays — the label should still not collide
inside a portfolio), and say so in D1.

### CF-B7 — There is no repair path for the row that motivated all of this
*`zoom_out` B4*

Resolution happens on write. No route writes `symbol`, `isin`, or `exchange`. §12 defers
the edit route. The only remedy on paper is drop-and-reimport — and the CSV has no ISIN or
venue column yet, so a reimport reproduces the same unresolvable row.

**Recommend:** a one-shot re-resolve script (`scripts/reresolve_pricing_identity.sh`) that
walks existing assets, resolves, prints what it found, and writes on confirmation. It is
also the answer to CF-M2 below.

### CF-B8 — Measure the positive case
*`zoom_out` B3*

I measured the negative twice (`GTQ1` 404s, `GTQ1.DE` 404s) and the ambiguity (303
records). I never measured that ISIN + venue → provider symbol → **an actual price** for a
real failing holding. If that chain does not close, this is a schema change that leaves the
bug live.

**Recommend:** one `curl` pair against the real ISIN before stage 1, recorded in §1. This
needs the ISIN of the GTQ1 holding from you.

---

## Category A — PROPOSE FIX: defects I can repair in the text

**Status 2026-12-01: applied to the spec**, except A10's empty cells, which turned out to be
a decision about a documented route and an agent tool and is registered as O8.

One reviewer claim was checked and found **wrong**, and the spec now says so rather than
keeping it: `asset_id INTEGER REFERENCES assets(id)` is **not** fatal. Postgres allows an
INTEGER foreign key onto a BIGINT key (cross-type integer equality exists), so it would have
applied cleanly and been a latent overflow above 2^31, not a migration failure. The BIGINT
change is still right — match the referenced type — but the reason changed. Checked 2026-12-01
against postgresql.org and Prisma issue #13062, which reports the behaviour directly.

### A1 — §4 DDL is wrong in two fatal ways
*CF-1: `design_critic` B2, `codebase_details` B1, `implementation_readiness`, `zoom_out` M1*
`asset_id INTEGER REFERENCES assets(id)` → **`BIGINT`**, both tables, and the backfill's
`SELECT a.id`. Postgres refuses an FK across incompatible types (SQLSTATE 42804) and
`sqlx::migrate!` runs at boot.

*CF-2: `design_critic` B1, `codebase_details` B2, `implementation_readiness`*
`length(symbol) = 9` → **`= 8`** (or `symbol ~ '^[A-Z]{6}=X$'`). As written the FX backfill
selects zero rows and `DROP TABLE historical_prices` then destroys every FX close —
silently, behind `ON CONFLICT DO NOTHING` and the word "best-effort". This is precisely the
"produces a number instead of an error" failure §1 says the document exists to eliminate.

### A2 — §5.4's call-site inventory is wrong and incomplete
*CF-8: all five reviewers*
`analytics.rs:969` is **not** an asset fetch — it is `fx_symbol(&asset.currency,
&portfolio.base_currency)`, an FX pair prefetch; its "After" must be `fx_rates`, not
"resolved provider symbol". Missing rows: `analytics.rs:985` `resolve_close(… ,
&asset.symbol, …)` — the tax-report path that produced the original error;
`currency_service.rs:612/621/767/904`; `backup/export.rs:331`; `backup/restore.rs:394`.
Stage 1 built from the current table ships broken.

### A3 — §9's gate list is additive only; three existing gates break
*CF-6: `codebase_details` M3+M4, `implementation_readiness`, `design_critic` M9*
`check_migrations.sh:366-371` pins `historical_prices` columns and `:12` pins its
`(symbol, date)` as an ON CONFLICT target — all must be **removed**, and `assets.exchange`
added. `foreign_keys_test.rs:100` asserts exactly six FKs and **none cascading**; it
exists to forbid what D4 adds, and its own comment says a cascade "would silently widen
what they delete, which is worse". §11 praised the CASCADE and named the wrong test file.

### A4 — The test half of the change is absent entirely
*CF-6b: `implementation_readiness`, `codebase_details` M5*
`tests/common/mod.rs:551` `seed_price(symbol, …)` is the shared helper nearly every pricing
test uses, and several callers seed prices for symbols with **no asset row at all**. With
`asset_id NOT NULL REFERENCES assets(id)` a price row cannot exist without an asset — a new
rule the spec never states, with a new `seed_price` signature nobody has specified. Plus
`price_uniqueness_test.rs` (whose whole subject is the old PK), `fx_pricing_test.rs`,
`analytics_test.rs`, `pricing_outage_test.rs`, `backup_test.rs` (including a
`CREATE TRIGGER … ON historical_prices`), and in-`src/` fixtures in `currency_service.rs`,
`stats_engine.rs`, `tax_engine.rs`.

### A5 — Stage 1 cannot compile and the file list never names `models.rs`
*CF-5: `implementation_readiness`, `codebase_details` N4*
`ALTER TABLE assets ADD COLUMN exchange` breaks nine `SELECT * FROM assets` macros that
decode into `models::Asset` — `check_sqlx_cache.sh`'s own worked example is this exact
mutation. It also changes `AssetOut`, `docs/openapi/openapi.json` (CI-diffed), and
`frontend/src/types/api.d.ts`.

### A6 — §11's restore claim is false
*CF-3: `design_critic` B3, `codebase_details` M8, `implementation_readiness`*
"a restore is per-portfolio, so the mapping is unambiguous" — `restore.rs:301` iterates
every portfolio in the bundle, `bundle.prices` is flat and unattributed, and the repo
*tests* that the same symbol may appear in two portfolios ("the same security in two
portfolios is the ordinary case"). The fan-out rule must be stated, not assumed.

### A7 — The currency diagnosis points at the wrong site, and misses a second copy
*CF-9: `design_critic` M1, `codebase_details` M6, `zoom_out` M7*
The backend `detect_currency` is only reached when a caller posts `""` — and no in-repo
caller does: `CsvImportModal.tsx:125` posts a literal `currency: 'USD'`, and
`staging.rs:1396-1399` falls back to the portfolio's base currency. The guess that
actually fires for UI-created assets is `PortfolioDetail.tsx:25` `detectCurrencyFromSymbol`
— a second, divergent table (no `.MC` branch) applied on every keystroke at `:501`. D7 as
written demotes neither. Cheaper and better: Yahoo's chart envelope already carries
`meta.currency`, which the app does not parse today.

### A8 — §9 cites a review record that says something else and was closed
*`codebase_details` M7, `implementation_readiness`*
Open item #1 reads "FX conversion path has no backend test", was **Discharged 2026-11-09**
by `tests/fx_pricing_test.rs`, and never mentioned a seam. The justification for the trait
must not rest on it.

### A9 — §5.3 batching has no failure path
*CF-M: `codebase_details` M10, `design_critic` M7*
`lookup.rs:102-106` maps **any** non-2xx — 429 included — to `None`, and `resolve_isin`
then falls through to a Yahoo search per ISIN. A rate-limited 300-asset reimport becomes 30
failed batch calls followed by up to 300 Yahoo searches, each reported "not found" rather
than "rate limited". Needs: a `RateLimited` outcome, a rule that 429 never falls through to
the Yahoo fallback, and a §10 step for `OPENFIGI_API_KEY` (or an explicit "runs anonymous"
statement).

### A10 — §7's taxonomy is not mapped to any surface
*CF-14: `implementation_readiness`, `design_critic` M5*
Only two of five rows name a status. Unspecified: what `GET /api/assets/lookup` returns for
`Ambiguous` (its `AssetLookupResult` has no candidates field), what the MCP `lookup_asset`
tool returns, whether `NoUniversalId` is a staging validation error or a new refusal code,
and how `UnknownSymbol` relates to the tax report's existing `missing.add_price()` 422. The
table also renames `ProviderUnavailable`→`ProviderDown` and drops `NoData` without mapping
from the enum that five call sites match exhaustively.

### A11 — Structural repairs
*`structural` M1–M8, N9–N15*
§2 and §12 duplicate five of six rows; §12's only substantive row is a decision, not a
deferral; §9 and §13 stage 5 make incompatible claims about when the code is clean (the
gate can only fail *before* stage 3); §3's preamble promises a rejected alternative for
each decision and D5–D9 do not deliver; the status line contradicts itself and there is no
metadata block per house style; D-numbers are never referenced from the sections they
govern; §11's "the code must say so" is not a mitigation, and `asset_prices` has no
`owner_id` — ownership is now transitive, which the access gate has never had to see.

### A12 — Citation and prose repairs
`lookup.rs:117-120`→`117-121`; `backup/mod.rs:74-76`→`73-75`; `services/assets.rs:94-98`→
`95-99`; §1's `detect_currency` summary omits seven more branches and the `contains("USD")`
substring rule; "**No route writes `symbol`**" should read "*updates*"; §5.3's "no daily cap
is published" is absence of evidence, not absence of a cap; `k8s-titan` paths must be
marked as a different repository; `models::HistoricalPrice` becomes dead; §10's
`Recreate`/`replicas: 1` claim is not checkable from this repo and the in-repo
`k8s/app-deployment.yaml` declares no strategy at all.

### A13 — Missing constraints and columns
`exchange` has no CHECK or MIC validation; `provider` and `source` are closed vocabularies
with no CHECK on a brand-new empty table (the one case where "inventory live values first"
does not apply, so it is free); no index on `assets(isin)`; `resolved_at` has no writer and
no reader; D7's resolved currency has nowhere to live.

---

## Settled findings

None yet.

## Open question for the next round

Whether this is one spec or three. CF-B1 and CF-B2 together suggest the honest shape is:
**resolver + identity** (fixes the bug), **price-table ownership** (fixes the shared-table
hazard), **import UI** (makes it stick). Each has its own risk profile and its own rollback.

---

# Round 2 — 2026-12-02

Five fresh reviewers, no prior report. The target was the spec AFTER round 2's own repairs
(CF-B1..CF-B8 adopted in one pass at `7069a70`), so this round audited the result.

| Reviewer | Blockers | Majors | Nits |
| --- | --- | --- | --- |
| design_critic | 3 | 12 | 4 |
| codebase_details | 3 | 6 | 6 |
| structural | 2 | 12 | 11 |
| implementation_readiness | 6 | 4 | 3 |
| zoom_out | 3 | 4 | 2 |
| **Total** | **~12** | **~44** | **~26** |

**NOT CLEAN, and the shape of the failure is the finding.** Round 2 removed the highest-risk
work (the price-table split) and the document GREW 735 → 978 lines. zoom_out's verdict on
that arithmetic: *"rounds 1 and 2 increased length by 33% while scope fell by ~65%, which is
the signature of a review loop that has started reviewing its own minutes."*

**What converged (3+ reviewers each):**

1. **§8 still describes dropping `historical_prices`** — "every `historical_prices` read and
   write gone … a leftover `SELECT *` against the dropped table". D4 carries a `Refusal:`
   for exactly that, and §4 says the tables are untouched. An implementer following §8
   would do the split's work in slice 1.
2. **The no-`asset_pricing_identity`-row behaviour is undefined**, stated three ways: §5.4
   (resolved symbol), §13.1 ("priced by its label until somebody edits it"), §9's gate
   (fails any tree passing `asset.symbol`). They cannot all be true, and they imply opposite
   deploy days. The population is knowable and large: `CsvImportModal.tsx` has no ISIN
   column, so every CSV-imported asset can never be resolved.
3. **`ResolveOutcome::Resolved { currency }` is unfillable** by the only adapter shipped.
   OpenFIGI's `/v3/mapping` returns `figi`, `name`, `ticker`, `exchCode`, `securityType`,
   `marketSector`, `shareClassFIGI`, `securityDescription`, `securityType2`, `compositeFIGI`
   — measured, no currency. D7's slice-1 claim, §4's column and §13's slice list all assume it.
4. **Resolve-on-save has no injection point, and the proposed one holds a transaction across
   HTTP.** `insert(&mut PgConnection, …)` has 14 call sites (10 in `write_seam_test.rs`);
   `create_asset` does `pool.acquire()` with no `begin()`, so "the same transaction as the
   asset row" is false as written; `staging::apply` holds a transaction, a `FOR UPDATE` and
   an advisory lock, on a pool capped at 5, and would call the resolver per asset inside it.
   §5.3's batching is architecturally impossible at that seam.
5. **The bundle `v2` has no generation mechanism.** `backup/schema.rs` renders one versionless
   document from the live structs and asserts byte-identity with `v1.json`; CI's diff
   hardcodes that path. Adding `exchange` turns the drift test red against `v1` with no way
   to regenerate it that does not destroy the released artifact.
6. **§5.4's `stats_engine` row silently zeroes every series.** `symbols` (`:132`) is built from
   `a.symbol`, `price_map` is keyed by that loop variable (`:142`), and the read is by
   `asset.symbol` (`:269`). Changing the argument at `:139/:154/:195` swaps the keys and the
   lookup misses — `.unwrap_or(Decimal::ZERO)` hides it, and `has_prices` still passes.
7. **D1's `(isin, exchange)` has no 4xx path.** `WriteError` has no MIC variants and
   `From<WriteError> for Status` is total, so a lowercase MIC hits §4's `upper()` CHECK →
   `Database` → 500; an unknown MIC promised "refused at the write boundary" (§5.2) has no
   variant, no status and no test.

**Verified by the author, not accepted on assertion:** the four "phantom register" pointers
(§5.4 → §14 on a route to edit identity; D4 → §14 "that argument is open"; D4 → §12's
"deferral of the restore remap"; §11 → "§4's notes") — none of those rows or notes exist, and
O3 says the opposite of D4. `lookup.rs:88` is a blank line (client `:86`, URL `:90`).
`a_newer_schema_version_is_refused_naming_the_accepted_set` sets `schema_version = 2` and
asserts refusal, so it breaks the moment v2 is accepted and §9's list omits it.
`scripts/` lives at `backend_rust/scripts/`, not the repo root.

**The three design holes, with zoom_out's recommendations (not yet applied):**

- **No-row behaviour:** price by label — absence of a resolution is a *cache miss*, not a
  failure — and rewrite §9's gate to `COALESCE(resolution, asset.symbol)`. Refusing breaks
  every CSV-imported asset on deploy and cannot be repaired without an ISIN.
- **Currency:** drop D7's slice-1 claim. The column is written NULL and read by nothing in
  slice 1; D7 becomes a statement of the target for a later slice. Zero code, zero risk.
- **Bundle v2:** pick one — `--print-backup-schema` gains a version argument rendered from a
  frozen v1 struct set, or `v1.json` becomes frozen history that a hash pins instead of the
  generator. "It is generated" is currently a wish, and the two answers produce different
  diffs.

**Also recommended:** split slice 1 at the read-path boundary. **1a** records identity
(column, table, resolver, adapter, write path, bundle v2, repair script, tests) with no
read-path change, so a revert costs nothing. **1b** consumes it (§5.4's call sites, the gate,
the fallback rule) and is the only part that changes what an existing user sees. The four
live open decisions (O8, O9, O10, O11) all sit on the 1b boundary, which is why they
currently block the whole slice.

**Stopping rule adopted:** answer the three holes, apply the cuts, and stop. Target
~500–560 lines. Do not run a round 3 against the full text — the next review should be the
implementation diff, where the tests run.
