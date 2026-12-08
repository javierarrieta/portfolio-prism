# Pricing identity: an asset is an ISIN and a venue, not a ticker

- **Date:** 2026-12-01, rewritten 2026-12-02 after review round 2.
- **Status:** **1a and 1b shipped.** Three decisions were taken on 2026-12-02 to close round 2's
  design holes. Slice 3, the price-table split, has landed on this branch too (`d8c254b..dc42efc`),
  and slice 2 — **O10**, the import endpoint — was answered and built on 2026-12-05 (§6, §14), so
  what §14 still holds open is **O11**, which is operator work on deploy day rather than code.
  **Slice 1a shipped 2026-12-02** (14 commits, `e09db93..b5f91df` on `feat/pricing-identity-1a`,
  merged to `docs/pricing-identity-spec`): the column, the identity table, the resolver and its
  adapter, the write-path wiring, the bundle `v2` and the repair command, with all eleven gates
  green. Two statements below were corrected after it shipped — §5.1's route behaviour and
  §5.3's `Retry-After` — because the code diverged from what this document predicted.
- **Scope:** two PRs, **1a** (record identity) and **1b** (consume it), plus a later import
  UI. §13 is the landing order and is the authority on what belongs in which.
- **Not a bug fix.** The defect that motivated this work shipped separately (PR #101) and
  needed none of this. What remains is latent risk: a provider symbol derived from a ticker
  string is silently reassigned by the real world (§1). The operator kept this work open on
  that basis.
- **Supersedes:** the ordering in `docs/roadmap/pricing-identity.md` — its step 1 shipped as
  #92, and its steps 2–3 are what this design replaces.
- **Review record:** `goldfish_review_report.md` (repo root) holds both rounds.
- **Implementation plan:** `2026-12-02-pricing-identity-1a.md` and
  `2026-12-02-pricing-identity-1b.md`, both executed. Their checkboxes were not maintained during
  implementation — the work shipped, the boxes did not move. The split's plan carries its own
  status block.

Claims marked *measured* were run against the code at `0bb33d3` (which contains PR #101), the
live cluster's manifests, or the public providers. Everything else cites the line it reads.

## 1. Problem

One string, `assets.symbol`, is doing four jobs: the human's name for the holding, the
portfolio-unique identity (`uq_assets_portfolio_symbol`), the key into `historical_prices`, and
the **provider's** symbol. Only the first is a label. The middle two want a stable identity;
the last is a foreign naming scheme that the real world reassigns.

**The dangerous direction is a 200 for the wrong issuer, not a 404.** Measured on 2026-12-01:
CNMV recorded SIBE code `GAM` for Siemens Gamesa until 2017. OpenFIGI still returns `GAM` rows
for that ISIN. `GAM.MC` answers 200 with a live EUR quote and history back to 2016 — and it is
General de Alquiler de Maquinaria, a plant-hire company. A symbol-keyed cache cannot tell the
difference, and nothing in the schema would notice.

Two supporting measurements:

- **One ISIN is not one listing.** `US0378331005` returns **303** records from OpenFIGI, and
  OpenFIGI's `/v3/mapping` response carries `exchCode` but **no `micCode`** (§5.2). Without a
  venue there is no rule inside the payload that picks the listing the user meant.
- **The currency is guessed, twice, from the ticker.** The CSV importer literal is `'USD'`
  (`frontend/src/components/CsvImportModal.tsx:125`), the form guesses per keystroke
  (`PortfolioDetail.tsx:25`, applied at `:501`), and the backend's `detect_currency`
  (`services/currency_service.rs:1097`) infers from a suffix table. For a EUR holding stored as
  USD this is a wrong number, never an error.

**What this is not.** `No price for GTQ1` — the failure that opened this investigation — was a
closed position being required to have a live price. PR #101 fixed it. §15 records that, so a
reader does not expect this design to fix a failure they can see.

## 2. Goals and non-goals

**Goals.** Each is stated so a reviewer can say yes or no.

- **G1 — Identity is recorded, never guessed.** An asset stores `isin` and `exchange` (ISO 10383
  MIC); a provider symbol is derived and cached in `asset_pricing_identity`, never stored on
  `assets`. (1a)
- **G2 — Resolution is testable without a network.** The resolver sits behind one trait with a
  fake; the price path keeps the seam the repo already chose and enforces
  (`src/test_provider.rs`, `check_pricing_seam.sh`). (1a)
- **G3 — Nothing that prices today stops pricing.** A failure to resolve never fails an
  existing asset: absence of a resolution is a **cache miss**, and the read path keeps using the
  label until a resolution exists (§5.4, decision 1). (1a, enforced in 1b)
- **G4 — A venue survives the documented recovery path.** `exchange` round-trips through a
  backup bundle, at a `v2` (§D10). (1a)
- **G5 — The price path names the instrument.** Call sites ask for the *resolved* symbol; a
  repo gate makes a regression fail the build rather than a report. (1b)

**Non-goals.**

- **The `asset_type` `CHECK`**, `external_ref` identity, and #95 (`sync_splits_for_asset`
  reporting an outage as a clean sync) — different defects, different branches.
- **Per-user rate limiting** (#35) and any distributed limiter.
- **A route or UI that edits identity** (`symbol`, `isin`, `exchange`). §12 defers it; §5.4
  explains why its absence is load-bearing for this design.
- **Multi-provider failover UX.** `resolve_isin` already falls back; this design reuses that
  rather than redesigning it.
- **Changing the price-table key.** `historical_prices` stays `(symbol, date)`; its ownership
  and FX split are a separate specification (§13 slice 3).

## 3. Decisions

Each names what it rejects. **Implements:** points at the change; **Refusal:**/**Not here**
name the change it removes, because a decision that only refuses implements nothing.

### D1 — Identity is `isin` + `exchange`; `symbol` is a label

`assets.exchange` is nullable — a statement may not carry one. `symbol` stays as the printed
label and as the portfolio-unique key, and its meaning is narrowed rather than removed:
**`symbol` is a label that happens to be unique inside a portfolio; nothing resolves or prices
from it once 1b lands.**

The existing ISIN check widens. `services/assets.rs:74-91` refuses a second asset whose ISIN
already exists in the portfolio (`SELECT id … WHERE portfolio_id = $1 AND isin = $2` →
`WriteError::IsinExists` → 409), which forbids two listings of one fund. It becomes:

```sql
SELECT id FROM assets
WHERE portfolio_id = $1 AND isin = $2
  AND exchange IS NOT DISTINCT FROM $3
```

`IS NOT DISTINCT FROM`, not `=`: `exchange` is nullable and `= NULL` matches nothing, which
would silently admit the duplicate the check exists to refuse.

*Rejected: a database unique index on `(portfolio_id, isin, exchange)`.* Postgres 18 (the
cluster runs 18.6, measured) supports `UNIQUE NULLS NOT DISTINCT`, so this is a real option
rather than an unavailable one — it is rejected because the write-path check can express the
rule and the index adds a migration, an audit-first job against live data, and a constraint
failure mode (raw 23505) for a rule this design would rather state in one place. If a later
migration wants it in the database, it needs `NULLS NOT DISTINCT`; the plain form would look
like enforcement and enforce nothing.

*Rejected: dropping `uq_assets_portfolio_symbol`.* Two rows called `SWDA` in one portfolio make
every CSV ambiguous, and the index costs nothing. What changes is only what `symbol` *means*.

**Implements:** §4 (1), §5.4.

### D2 — The provider symbol is derived, never stored on `assets`

No `assets.pricing_symbol`. Provider coupling lives behind the `IdentityResolver` seam (§5.1)
and in a table that is regenerable and deletable.

*Rejected: `assets.pricing_symbol` (nullable, provider-facing), the roadmap's step 3.* It puts a
provider's naming scheme into the identity table, so a second provider becomes a schema
conversation and the first provider's deprecation becomes a data migration. It also cannot
express two listings of one ISIN without a second column.

### D3 — Venue from the statement; a human picks when it does not disambiguate

`exchange` is filled from the import when present; the resolver refuses to guess when ISIN +
venue leaves more than one listing, and the UI asks. The human's choice is recorded as
`source='human'` **and** written to `assets.exchange` — otherwise the picker repairs a cache
row and leaves the asset unable to resolve again (§13.1 would then be unable to repair it).

*Rejected: picking the exchange with most volume, or the first `exchCode` that answers.* That is
the `exchCode == "LX"` rule at `api_routes/lookup.rs:119-121`, and it is a guess dressed as a
preference: it picks Lisbon for any ISIN with a Lisbon line and cannot report that it chose.

**Implements:** §5.2, §6.

### D4 — Price series belong to the asset; FX is separated out — **in its own spec**

`historical_prices` should split into `asset_prices` (per `asset_id`) and `fx_rates` (currency
pair). That is the end state; **this document does not build it.** The split carries the only
`DROP TABLE` in the plan, the only restore remap, the only new CASCADE semantics and the only
backfill that can lose history — and it changes nothing a user sees. It gets its own
specification, its own rollback and its own deploy runbook (§13 slice 3).

The split's spec inherits three obligations, recorded here so they are not rediscovered:

1. Its backfill must join on `asset_pricing_identity.provider_symbol` **as well as**
   `upper(assets.symbol)`, because prices written after 1b are keyed by `SWDA.DE`.
2. FX pair rows are already excluded from bundles (`backup/export.rs:180-212` builds the set
   from holdings), and `fx_rates` is global market data — that must stay true.
3. The restore remap for `asset_prices` is deferred by §12 and belongs to it.

*Rejected: adding `asset_id` to `historical_prices` in place, keeping one table.* It delivers
the `asset_id` reads without the FX judgement or the CASCADE change and is the honest cheaper
option — rejected only because it leaves asset closes and FX rates under one key, which is a
separate defect with a separate risk profile. That argument belongs in the split's document,
where it will be made.

**Not here. Refusal:** any change to `historical_prices` in 1a or 1b.

### D5 — FX rates are not backed up (a constraint on the split's spec)

Already true today: `export.rs:180-212` builds the exported set from holdings
(`symbols.insert(a.symbol.clone())` at `:199`), so pair rows are never in a bundle. The split
must keep that true rather than introduce it. It changes nothing here.

*Rejected: exporting `fx_rates` as market data.* It would be the one bundle section that is
global rather than owned — the hazard `backup/mod.rs:73-75` names — and a re-fetch is cheaper.

### D6 — Resolutions are cached in their own table, with provenance

`asset_pricing_identity` is derived and disposable: deleting it costs lookups, not data.
`source` records which rule produced the row so the UI can show it and a human can overrule it.

*Rejected: resolving on every read.* Every portfolio open would pay a provider call, on the
path `analytics.rs:169-172` describes as hit on every open.

**Implements:** §4 (2), §5.1, §13.1.

### D7 — Currency comes from the resolved quote — **not in 1a or 1b**

The target stays: `get_price` already discards the chart envelope's `meta.currency`, and that
is the only trustworthy source. **But slice 1a ships one adapter (`openfigi`), and OpenFIGI's
mapping response carries no currency** (§5.2, measured) — so the resolver cannot fill it, and
§5.4 keeps `get_price`'s signature, so the price path cannot either. Writing a currency column
from an unavailable source is how a wrong number gets invented.

**Decision:** `asset_pricing_identity.currency` exists and is written **NULL** in 1a and 1b; it
is read by nothing. `detect_currency` (`services/currency_service.rs:1097`) and the backend
fallback (`services/assets.rs:95-99`) stay exactly as they are. Populating the column, and
replacing the two suffix guesses, is the import slice's work (§6), where the quote is already
in hand.

*Rejected: an extra provider call in the write path to learn the currency.* It buys a column
nobody reads at the cost of a network call inside a transaction (§5.1) — the exact shape 1a
exists to avoid.

### D8 — The import carries `isin` and `exchange`

`ProposalAsset` gains both as `#[serde(default)] Option<String>`, so an existing agent payload
that omits them still parses. `AssetCreate` gains them on the same rule — a plain required field
would 422 every current client.

**Implements:** §6.

### D9 — Migration `0007` is small and additive

`sqlx::migrate!` runs at startup, per-migration checksums make `0001_init.sql` immutable, and
the image builds from the `.sqlx/` cache with no database in reach (§8). What that leaves is a
migration that must be correct on a **populated** database — CI's service database and every
test database are populated by the time later migrations apply.

So `0007` adds a nullable column, an index and one empty table, and touches no row. There is no
backfill, because 1a moves no data.

*Rejected: bundling the price-table split into `0007`.* Three risk classes (drop, FX predicate,
`RAISE` guard) under one checksum that cannot be partially rolled back. The split gets its own
migration in its own spec.

**Implements:** §4, §8.

### D10 — `exchange` round-trips through the bundle, at a `v2` with a frozen `v1`

`BundleAsset` (`docs/backup-schema/v1.json`) has eight properties and
`additionalProperties: false`, so a restore **drops a venue today** — silently, because the
field never existed. A bundle is this app's documented recovery path
(`docs/backup-schema/README.md`), so an identity that does not survive one is not an identity.

**Decided: a second committed version.** `exchange` becomes a nullable `BundleAsset` property,
`docs/backup-schema/v2.json` is generated, `CURRENT_SCHEMA_VERSION` becomes 2,
`ACCEPTED_VERSIONS` becomes `&[1, 2]`, `restore.rs` gains a `v1 -> v2` step (a no-op on a
nullable field, and it must still be dispatched so the seam exists), and `collect()` gains the
MIC rule.

**And `v1.json` is frozen, pinned by hash.** `backup/schema.rs` renders one versionless document
from the live structs and asserts byte-identity with `v1.json`; CI diffs the same path. A second
version breaks both, and the two available repairs are not equivalent:

- *Rejected: a version argument rendered from a frozen `v1` struct mirror.* It keeps an
  executable definition of `v1`, but it also reintroduces a **regeneration path for an artifact
  the policy forbids regenerating** — and the drift test's own failure message instructs the
  reader to regenerate it. Keeping it safe would still require pinning `v1` by hash, which makes
  the mirror dead weight.
- **Chosen: `v1.json` is history.** It is not generated any more; a test asserts a hardcoded
  SHA-256 of its bytes. `--print-backup-schema` keeps printing the current version, and CI diffs
  `v2.json`. The cost is that `v1` has no executable definition; that cost was paid once, at the
  boundary, with `the_committed_schema_is_byte_identical_to_this_builds_output` **green** — so
  the freeze happens at a moment of verified correspondence, not a hopeful one. Record the test
  name and the commit in the migration that freezes it.

The README's byte-identity invariant is amended to *"byte-identical for the current version,
hash-pinned for released ones"*, and it gains a `### v2` register entry.

**Implements:** §9, §13 slice 1a.

## 4. Target schema

**1a is additive.** Nothing is dropped, renamed or re-keyed, so it applies to a live database
while the old binary is still serving (§10).

```sql
-- (1) The venue. Nullable: a statement may not carry one, and an asset with no ISIN has
-- nothing to resolve from anyway. ISO 10383 MIC, stored uppercase — and `insert` must
-- uppercase it, or the CHECK below turns a lowercase MIC into a raw 23514 the service maps
-- to a 500 (services/assets.rs:118). An unknown MIC is refused in the write path, not here:
-- the CHECK is the cheap half, the table lookup is the other.
ALTER TABLE assets ADD COLUMN exchange TEXT NULL
    CHECK (exchange IS NULL OR exchange = upper(exchange));

-- The resolver is keyed on ISIN and there is no index on it today.
CREATE INDEX assets_portfolio_isin ON assets (portfolio_id, isin);

-- (2) Derived, regenerable, deletable. NOT identity: deleting rows costs lookups, not data.
-- asset_id is BIGINT to match assets.id (BIGINT GENERATED ALWAYS AS IDENTITY, 0001_init.sql:50).
-- Postgres allows an INTEGER FK onto a BIGINT key, so an INTEGER here would apply cleanly and
-- then be unable to hold an id above 2^31 — a latent overflow, not a migration failure.
-- `provider` names whose dialect provider_symbol is written in: openfigi resolves, yahoo is
-- where the resulting symbol is spent. Adding a provider is an ALTER on this CHECK, which is
-- the point of naming it here.
-- `currency` is written NULL and read by nothing in 1a or 1b (D7).
CREATE TABLE asset_pricing_identity (
    asset_id        BIGINT NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    provider        TEXT   NOT NULL CHECK (provider IN ('yahoo', 'openfigi')),
    provider_symbol TEXT   NOT NULL,
    source          TEXT   NOT NULL
                    CHECK (source IN ('isin+venue', 'isin-unique', 'human')),
    currency        TEXT,
    resolved_at     DATE   NOT NULL DEFAULT (now()::date),
    PRIMARY KEY (asset_id, provider)
);
```

`PROVIDER` values are what the resolver writes, not a menu: slice 1a ships `openfigi` only, so
the `yahoo` value exists because `provider_symbol` is written in Yahoo's dialect (§5.1).

**What this schema does not touch: the price tables.** `historical_prices` keeps
`(symbol, date)`. 1b makes the price path *correct* by querying the resolved symbol; it does not
change how prices are stored. The split is slice 3 (D4).

## 5. The resolver

### 5.1 Shape — resolution only

```rust
/// Resolution only. Pricing keeps its existing socket seam (src/test_provider.rs, injected
/// through `base_url` and enforced by check_pricing_seam.sh): a trait mock there would
/// bypass URL building and response parsing, which is the code that actually failed.
#[async_trait]
pub trait IdentityResolver: Send + Sync {
    /// One outcome per query, order preserved. A transport failure is per-item
    /// (`ProviderDown`/`RateLimited`), never a whole-batch Err: one rate-limited job must
    /// not discard the items that resolved.
    async fn resolve_many(&self, batch: &[ResolveQuery<'_>]) -> Vec<ResolveOutcome>;
    /// Which dialect `provider_symbol` is written in, so the write path can key the table.
    fn provider(&self) -> &'static str;
}

pub struct ResolveQuery<'a> { pub isin: &'a str, pub mic: Option<&'a str> }
```

`ResolveOutcome` is §7's taxonomy: `Resolved { provider_symbol }`, `Ambiguous(Vec<Candidate>)`,
`NoUniversalId`, `UnknownSymbol`, `ProviderDown`, `RateLimited { retry_after }`. **No
`currency`** — D7.

**Injection: resolve before the connection, write inside the transaction.** `insert` keeps its
signature; a sibling does the writing:

```rust
pub async fn insert(conn, portfolio_id, create) -> Result<Asset, WriteError>;          // unchanged
pub async fn insert_with_identity(conn, portfolio_id, create, identity: Option<&Resolution>)
    -> Result<Asset, WriteError>;
```

`insert` delegates with `None`, so the ten `tests/write_seam_test.rs` call sites and
`apply_test.rs` do not change. Production callers resolve **first**, then call
`insert_with_identity` on one transaction so the asset row and its identity row commit together:

- `api_routes/transactions.rs:38-43` becomes `pool.begin()` → resolve → `insert_with_identity` →
  `commit()`. Today it is `pool.acquire()` with no `begin()`, so the "same transaction" claim
  requires that change and a commit-failure mapping.
- `agent/staging.rs:1074` already holds a transaction, a `FOR UPDATE` and an
  `pg_advisory_xact_lock`. **Resolution must be a pre-pass there, before `pool.begin()`**, over
  the batch's pending assets, batched per §5.3. Doing it inside the transaction would put N
  HTTP calls (10 s timeout each, `api_routes/lookup.rs:94`) behind the user's write lock on a
  pool capped at 5 connections (`db.rs:19-20`), on the path `agent/mount.rs:107-112` already
  names as the reason a long apply can 503 a human.

One OpenFIGI client, not two. `api_routes/lookup.rs:85-137` hand-rolls one (one job per request
at `:87`, any non-2xx → `None` at `:102-106`, the `exchCode == "LX"` pick at `:119-121`); the
resolver is the second unless `resolve_isin` delegates to it. Slice 1a must make `lookup.rs`
call the resolver with a one-element batch and map the outcome onto the route's existing
200/400/404. What the route does with `Ambiguous` is O8 (§14); until that is answered it keeps
its current 404, and the *client* is shared regardless.

**As shipped in 1a (2026-12-02), and it differs from this section's first draft.** The route
delegates to the resolver and then keeps its **Yahoo fallback for every non-`Resolved` outcome**,
`Ambiguous` included. A multi-listing ISIN therefore still answers 200 with Yahoo's first-search
result rather than a 404 — which is also what the route did before (it picked `exchCode == "LX"`,
then the first row, then fell through to Yahoo), so nothing got worse, but it is still a guess,
just Yahoo's rather than OpenFIGI's. The `LX` pick is what 1a removed. O8 is consequently narrower
than it looked: it is about the route's **response shape** (a `candidates` array, so a picker can
show what the resolver actually found) and about the MCP tool — not about which client asks.

`fx_symbol`'s `EURUSD=X` (`currency_service.rs:40`) does not move: it is existing behaviour, and
the pair's provider form stays in `historical_prices` until the split.

### 5.2 The venue mapping is a standard, not a guess

A MIC, a provider suffix and an exchange code are three vocabularies for one venue, and the
cross-reference between them is published, finite and testable. This is the line between this
design and `detect_currency`: that function infers a venue from a *security symbol*, which
contains no such information; the resolver maps a *venue the human stated* between two
vocabularies for it.

**The table is checked in**: a few dozen rows covering the venues this deployment's statements
can produce, unit-tested, no network at request time, built from OpenFIGI's published
exchange-code list by hand and reviewed row by row — not from intuition about suffixes, and not
by calling `/filter` at build time (§5.3 measures it at 5 requests/minute anonymous, so a live
generator would be rate-limited by the table it feeds).

**Measured 2026-12-02, and it is why the table is load-bearing.** OpenFIGI's `/v3/mapping`
response for `US0378331005` returns 303 listings with fields `figi`, `name`, `ticker`,
`exchCode`, `securityType`, `marketSector`, `shareClassFIGI`, `securityDescription`,
`securityType2`, `compositeFIGI` — **no `micCode`, no currency.** So a resolver keyed on MIC
cannot read the venue back out of the response; the MIC→`exchCode` hop is the only mapping, and
the payload contains no rule that picks one of 303 listings.

An unknown MIC is refused at the write boundary — not by the CHECK, which only enforces
uppercase. That needs a `WriteError` variant (`MicInvalid` → 400, beside `IsinInvalid` at
`services/error.rs:22`), the lookup in `insert`, and the same rule in `collect()` for bundles,
or a hand-authored bundle writes a bad MIC and the restore 500s.

### 5.3 Batching, because a reimport must survive the rate limit

Measured limits per 60-second window ([openfigi.com/api/documentation](https://www.openfigi.com/api/documentation)):

| | no key | free key |
| --- | --- | --- |
| `/mapping` requests | 25/min | 250/min |
| jobs per request | 10 | 100 |

`openfigi_lookup` today posts one job per request (`lookup.rs:87`), so a 300-asset reimport is
300 requests — twelve minutes anonymous, and a 429 well before that if anything else asks from
the same egress. Three rules:

- batch ISINs, 10 per request without a key and 100 with one;
- read `OPENFIGI_API_KEY`, mirroring `EODHD_API_KEY`'s read at `currency_service.rs:397`, and
  stay anonymous when unset. Measured 2026-12-02: Yahoo rate-limited this workspace's egress IP
  twice mid-measurement, which is what a shared egress looks like.
- **a 429 must not fall through.** `lookup.rs:102-106` maps any non-2xx — 429 included — to
  `None`, and `resolve_isin` then tries a Yahoo search per ISIN, so a rate-limited reimport
  becomes 30 failed batches plus up to 300 searches each reported "not found". `RateLimited`
  needs its own outcome, which 1a ships, carrying `Retry-After` when the provider sends it.
  **What 1a does not do: act on it.** `resolve_many` iterates chunks with no sleep, so a
  rate-limited repair over N assets issues N rapid requests, collects N `RateLimited` outcomes
  and reports them — fail-safe, because nothing is written and a re-run is idempotent, but not
  the backoff this paragraph asks for. The caller owns that: the repair command and the staging
  pre-pass should sleep for `Retry-After` between chunks. Recorded as a gap rather than left as
  an implied guarantee.

Batching bounds the *repair script* and the staging pre-pass. It does not bound the per-save
path: a single asset create resolves one ISIN. Slice 1a therefore does **not** fix reimport
cost; slice 2's import endpoint is where batching pays.

### 5.4 What stops using `symbol`

Two columns: **1a** records identity and changes no read; **1b** consumes it.

| Site | Today | 1a | 1b |
| --- | --- | --- | --- |
| `analytics.rs:187` | current price by `asset.symbol` | unchanged | resolved symbol, else label |
| `analytics.rs:880`, `:899` (`resolve_close`) | window read and provider fetch by symbol | unchanged | same fallback |
| `analytics.rs:1013` | per-asset close, `resolve_close(…, &asset.symbol, …)` | unchanged | resolved symbol |
| `analytics.rs:991` | FX prefetch, `fx_symbol(asset, base)` | unchanged | unchanged (already a pair) |
| `stats_engine.rs:132-134`, `:137`, `:142/:158/:204`, `:192`, `:194`, `:216/:237/:249`, `:268-269`, `:276` | every symbol-keyed map, written **and** read by `a.symbol` | unchanged | translation map (below) |
| `currency_service.rs:535`, `:572` | pair series by `fx_symbol` | unchanged | unchanged (FX) |
| `currency_service.rs:612`, `:621`, `:943` | provider call and cache reads keyed by symbol | unchanged | resolved symbol |
| `currency_service.rs:767`, `:904` (`cache_price`, split insert) | **writes** keyed by symbol | unchanged | resolved symbol |
| `currency_service.rs:960-963`, `:1025-1028` (`sync_splits_for_asset`) | takes `&Asset`, builds the URL from `asset.symbol` | unchanged | **signature change**: `symbol: &str` |
| `backup/export.rs:199`, `:331` (`prices_for`) | set built from `a.symbol`, then `WHERE symbol = $1` | unchanged | provider symbol in, label out (below) |
| `backup/restore.rs:394` | `INSERT INTO historical_prices (symbol, …)` | unchanged | restores under the label it was exported as |

**The fallback rule, which 1b depends on and §9's gate must encode.** A read path asks for the
resolved symbol; if there is no `asset_pricing_identity` row it uses `asset.symbol`, exactly as
today. Absence of a resolution is a **cache miss, not a failure** — no new `PricingError`
variant, no new `§7` outcome, no change to the WARN-and-continue paths at `analytics.rs:187-194`
and `stats_engine.rs:199`.

The population this protects is not hypothetical: `CsvImportModal.tsx:235` has **no ISIN
column**, so every asset imported through the documented path has no ISIN, cannot resolve, and
can never get a row until slice 2. Refusing on a missing row would stop every CSV-imported asset
from pricing on deploy day, and §13.1 could not repair them (`NoUniversalId`, no ISIN).

**`stats_engine` is not a call-site edit.** `symbols` (`:132`) is built from `a.symbol` and is
the same expression whose value is passed at `:139/:154/:195`; `price_map` is written with that
loop variable (`:142`) and read by `asset.symbol` (`:269`). Changing the argument alone makes
every lookup miss — `.unwrap_or(Decimal::ZERO)` at `:269` turns it into a silent zero, and
`has_prices` at `:192` still passes so not even a WARN fires. 1b introduces an explicit
label↔provider translation map and inserts under the label, or refactors the three maps; it is
a keyspace change, and §9 gives it a series-equality test rather than a call-site assertion.

**`sync_splits_for_asset` takes `&Asset`**, so it cannot be handed a different symbol. 1b changes
its signature to `symbol: &str`; callers are `analytics.rs:270`, `currency_service.rs:1634` and
`tests/split_sync_throttle_test.rs:175/184/206`. That is an API change, stated as one.

**Export/restore, stated precisely.** `export.rs:199` builds the symbol set from `a.symbol`; if
1b switches it to the provider symbol, the bundle's `prices[].symbol` becomes `SWDA.DE` while
`assets[].symbol` stays `SWDA` — a change to the meaning of a bundle field. **1b keeps the
bundle keyed by the label**: export resolves label→provider to read, then emits under the label.
Leaving the bundle's meaning alone is what keeps D10's `v2` a one-field
bump instead of a format rewrite.

**Correction (2026-12-08).** The sentence above said "and restore re-resolves"; the shipped
restore does not, and does not need to — `prices[]` is label-keyed and lands directly in
`asset_prices`, whose key is the asset the restore has just created. What is true instead:
the bundle carries `assets[].exchange` and `isin`, not `asset_pricing_identity`, so a
restored asset has **no** resolution row and the price path falls back to its label until
`--reresolve-identity` runs. That is D6's "derived and disposable" cache behaving as
designed, but it is a step an operator has to know about; `docs/postgres-cutover.md` §6
names it, and the `replace` plan warns that it deletes the cache.

## 6. Import path and the review UI (slice 2)

Per asset the preview shows the resolved provider symbol and the rule that produced it, a
listing picker when the resolver returns `Ambiguous`, the **currency from the resolved quote**
(D7's home), and a priceability verdict naming the symbol it tried.

The currency work is bigger than replacing `detect_currency`: three sites guess today — the
importer's literal `'USD'` (`CsvImportModal.tsx:125`), the form's keystroke guess
(`PortfolioDetail.tsx:25`, applied at `:501`), and the backend fallback
(`services/assets.rs:95-99`) — and the cheapest mechanism is to stop discarding
`meta.currency` from the chart envelope Yahoo already returns.

The CSV importer gains `isin` and `exchange` as mappable columns, and they travel the whole
create path (`AssetCreate`, `AssetOut`, `insert`'s column list — D8), not only `ProposalAsset`.

**Open, and it is the section an implementer cannot work from:** every item needs a server round
trip per asset; no endpoint is named, no batch size is set against the 25/minute limit, and
nothing defines a provider that goes down mid-preview. O10 (§14).

**Answered and built 2026-12-05.** `POST /api/assets/resolve-identity` is this section's endpoint
(`backend_rust/src/api_routes/resolve_identity.rs`): one request per batch, 100 items, one outcome
per item in request order so a preview lines up without a second lookup, and a `provider_status`
of `ok | rate_limited | down` that leaves the rows which resolved resolved — so a preview renders
during a provider's bad minute instead of refusing over it. The cap is arithmetic against the
25/minute window, not a page size chosen for the UI. The design is
`2026-12-05-import-identity-resolution-design.md` §4, and §14's O10 row records the answer.

**The currency half of this section is deferred again, to its own spec.** The reasoning is §2.3 of
that spec and it is short: the resolver cannot supply a currency. `ResolveOutcome::Resolved`
carries none (D7), the provider's mapping response carries none, and filling it means reading the
Yahoo chart envelope's `meta.currency` — a pricing-layer change with its own three-site inventory.
So after this slice the preview still shows a guessed currency, and for most instruments that guess
is still `USD`.

## 7. Failure taxonomy

`#92`'s split — `NoData` ("we asked, there is nothing") versus `ProviderUnavailable` ("we could
not ask") — is the foundation and is not free to rename: `PricingError` is matched
exhaustively at five sites (two inside `currency_service` itself), so a new outcome is a mapping
exercise against that enum, not a replacement.

| Outcome | Meaning | Import | Dated report | REST lookup | MCP `lookup_asset` |
| --- | --- | --- | --- | --- | --- |
| `Resolved` | one listing | proceed | normal | 200 | result |
| `Ambiguous(candidates)` | ISIN (+venue) left a choice | picker | — | 200, `symbol` null, `candidates` | same body as the route |
| `NoUniversalId` | no ISIN, nothing to resolve | proceed, no identity row | label fallback (§5.4) | 404 (Yahoo fallback first) | `not_found` |
| `UnknownSymbol` | provider has never heard of it | proceed, no row | 422 via `missing.add_price()` | 404 today | `not_found` today |
| `ProviderDown` | could not ask | proceed, no row | 503 | 404 after the Yahoo fallback | `not_found` |
| `RateLimited` | asked, told to come back | caller sleeps `Retry-After`, then proceeds without | 503 + `Retry-After` | 404 after the Yahoo fallback | `not_found` |

`UnknownSymbol` must never be reported as `ProviderDown` — the inversion #92 removed.

The import column follows §5.4's fallback: **a resolution failure does not fail the write.** The
asset is created without an identity row, priced by its label, and repaired later (§13.1). That
is what keeps a provider outage from becoming a create outage.

**These cells were a gap and are now filled** (O8, answered 2026-12-03). The table above is
what both surfaces do: `GET /api/assets/lookup` answers an ambiguous ISIN with 200, three null
fields and a `candidates` array, and the MCP tool returns the same body as a successful call.
The pick rule that used to pick `exchCode == "LX"`, then the first row, then fall through to
Yahoo is gone — that was the guess. The picker that consumes `candidates` is slice 2 (O10);
until it exists, the user is told a listing must be chosen and types the symbol.

## 8. Artifacts, and the `.sqlx` cache

**1a adds a column to `assets`, so every `SELECT * FROM assets` macro re-prepares**: `assets.rs:59`,
`analytics.rs:136/:325/:395`, `portfolios.rs:144/:230`, `transactions.rs:91/:445`,
`tools.rs:602/:683`, and the `INSERT … RETURNING *` at `assets.rs:103`. Add entries for the
widened ISIN `SELECT` (`assets.rs:82`), `insert_with_identity`'s writes, and §13.1's
`ON CONFLICT (asset_id, provider) DO UPDATE`. Nothing is deleted, so no entry goes stale by
disappearing — the `.sqlx` failure mode is a *changed* query whose cached entry still compiles,
and `check_sqlx_cache.sh:9-15` is what catches it.

Order, and it is the substance:

1. `bash scripts/dev-db.sh` from `backend_rust/`, export the `DATABASE_URL` it prints.
2. `sqlx migrate run --no-dotenv`, so the database is at `0007`.
3. `cargo sqlx prepare -- --all-targets` after the code compiles, not before — a prepare run
   against code that does not build caches nothing.
4. Regenerate the three CI-diffed artifacts: `--print-openapi`, `--print-backup-schema` (now
   `v2.json`, §D10), and `npm run generate-types` from `frontend/`.

## 9. Verification gates

All twelve backend gates from `AGENTS.md` in CI's order, plus the artifact diffs. Split by slice
because they do not break the same way.

**1a — existing expectations that change:**

- `tests/foreign_keys_test.rs:100` asserts six FKs and none cascading. 1a adds a **seventh,
  cascading** one (`asset_pricing_identity` → `assets`); the test names it and says why a
  derived, regenerable table may cascade where the six hand-written ones may not.
- `check_migrations.sh` **gains** pins: `want assets exchange text`, a `want_notnull` for
  `asset_pricing_identity`'s columns, `want_pk asset_pricing_identity`, and — because the file
  already pins exact definitions for the symbol index (`:287-327`) for exactly this reason — a
  `want_…_check` for `assets_exchange_check`. The `historical_prices` pins (`:366-371`, the PK
  at `:449`) **stay untouched**, and `assets_portfolio_isin` is pinned as a plain index or
  recorded as deliberately unpinned.
- `accepted_versions_are_exactly_v1` (`backup/mod.rs:676`) becomes `…_v1_and_v2`.
  `a_newer_schema_version_is_refused_naming_the_accepted_set` (`:1101-1110`) sets
  `schema_version = 2` and asserts refusal — it **breaks** when v2 is accepted and must assert
  `3` refused instead. Both are easy to miss and neither is optional.
- `tests/write_seam_test.rs` gains the `(isin, exchange)` case beside its existing
  `SymbolExists`/`IsinExists` coverage (`:158`, `:183-208`, `:299-320`), including a lowercase
  MIC landing as a 400 rather than a `Database` 500.

**1a — new:**

- **A hash test for `docs/backup-schema/v1.json`** replacing its byte-equality test, and the
  byte-equality test re-pointed at `v2.json` (§D10). CI's backup-schema diff moves to the same
  path.
- **A bundle round-trip for `exchange`**: export an asset with a venue, restore, assert it
  survives — today it does not. Plus a `v1` fixture restored through the dispatch, asserting the
  venue comes back null rather than the restore failing.
- **Hermetic resolver tests**: the resolver is the seam with no test path today
  (`lookup.rs:86` builds a fresh `reqwest::Client` per call with no injection point). The fake
  covers `Ambiguous`, `UnknownSymbol`, `ProviderDown`, `RateLimited`. The price path keeps
  `src/test_provider.rs`.
- **Repair-script tests** (§13.1): a dry run writes no row, and `--apply` writes exactly what
  the dry run printed, leaving an `Ambiguous` row untouched.
- `check_pricing_seam.sh` must also catch the resolver's client constructor, not only
  `CurrencyService::new()`.

**1b — new:**

- **`scripts/check_no_symbol_pricing.sh`**, wired into `ci.yml`, `AGENTS.md`'s gate list and
  `docs/auth-testing.md` §0 — an unwired gate is the failure `AGENTS.md:134-137` records
  ("they ran in no job at all"). Its predicate must encode the §5.4 fallback, so it fails on a
  site that bypasses the resolution lookup, not on the legitimate `COALESCE(resolution, label)`.
  That is weaker than "never mentions `asset.symbol`", and the difference is stated rather than
  implied.
- **A mutation test for that gate**, `tests/access_gate_test.rs`'s pattern.
- **A series-equality test for `stats_engine`**: an asset whose label and provider symbol differ
  produces the same `portfolio_values` before and after 1b. Without it, the silent-zero failure
  in §5.4 is invisible.

**Not in either slice** (they belong to the split's spec): `migration_type_check`, the backfill
fan-out/guard cases, `price_uniqueness_test`, and any `seed_price` signature change.

## 10. Deployment

**1a has no data migration.** It adds a column, an index and a table; nothing is dropped and no
row is touched, so the old binary keeps reading `historical_prices` while the new one rolls and
there is no window between migrating and deploying. The image roll still costs a restart — the
live deployment is `Recreate` with `replicas: 1` (measured 2026-11-15, recorded in the separate
`k8s-titan` repository at `k8s-titan/apply/50-apps/portfolio-prism/`; nothing under this repo's
own `k8s/` is applied by anything, see `k8s/README.md`).

**1b changes what existing assets are priced by.** The first report after it may refetch price
history under provider keys for assets whose label and provider symbol differ — a full-book
refetch against a per-IP limit §5.3 measures at 25/minute. That is a deploy-event property, not
a cache detail, and it is why 1b ships separately with its own rollback: reverting 1b restores
label-keyed reads, which still work because nothing was deleted.

**That refetch has a failure half, and it is the one way 1b can fail a report that used to
succeed.** A resolved asset's first post-deploy report abandons its label-keyed
`historical_prices` rows and refetches under the provider spelling; if the provider is
unavailable at that moment the report returns **503** (`ProviderUnavailable` →
`CloseFailure::Provider` → `ReportError::provider`) even though a label-keyed close was cached
and would have answered before 1b. A **422** is the other case and is not the same event: the
provider answered and the resolved spelling has no close at or before the date — a stale or
delisted resolution — which is a `NoData` miss and becomes `missing.add_price()`, 422
`no_data`. The 503 is retryable and a retry reads the warm cache; the 422 is not, because the
resolution has to be replaced and neither slice provides a way to do that (§12).

Rollout by drop-and-reimport stays available and is now optional. Who runs the migration is O11.
`pg_dump` before applying regardless. If `OPENFIGI_API_KEY` is wanted, it is a Secret in
`k8s-titan`, not a code change.

**The split's deploy is the opposite shape** and must not be described by this section: it drops
`historical_prices`, which the running old binary reads on every price path, so it needs its own
runbook with its own outage window.

## 11. Risks

- **Ticker reuse: a cached `provider_symbol` can silently come to mean a different company**
  (§1). The cache is permanent (O9), so a resolution that was right when made can become wrong
  with no signal. Mitigation is **not** a better mapping — it is storing the FIGI (per-listing,
  never reused) and re-checking the resolved name against the asset's name on read. **That
  mitigation is not implemented in 1a or 1b**: it needs a FIGI column and a read-time check, and
  it is listed here as an accepted gap rather than a solved problem.
- **Both resolvers down.** Nothing new resolves. Existing assets keep pricing by label (the
  fallback), and `source='human'` stays available. The same persistence is why a wrong
  resolution is permanent: nothing expires on a timer (O9), the repair command does not
  re-resolve a row unless it is asked to, and `--force` is that explicit ask.
- **The MIC table is wrong for a venue.** A wrong mapping produces `UnknownSymbol` — loud, not a
  wrong price. The dangerous direction, a mapping to a *different real listing*, is caught by
  the UI showing the resolved symbol before anything is written. A MIC with no row collapses
  into `UnknownSymbol` today and should name the MIC it tried.
- **1b's first deploy refetches price history.** See §10. Bounded by the provider's limits, not
  by this document's.
- **Provenance is not proven to the access gate.** `asset_pricing_identity` is owned transitively
  (`asset_id → assets.portfolio_id → portfolios.owner_id`), and `check_access_gate.sh` only
  inspects `src/api_routes` handlers — it cannot see this. The gate that can is
  `tests/isolation_test.rs`, and **§9 owes it a case for the new table**.
- **`asset_prices`/CASCADE/restore-remap risks belong to the split's spec** (D4) and are not
  restated here; D4's three obligations are the handover.

## 12. Explicitly deferred

| Item | Why |
| --- | --- |
| A route or UI that edits `symbol`, `isin` or `exchange` | §5.4: the absence is load-bearing; needs 1b first |
| The restore remap for `asset_prices` | belongs to the split (D4) |
| Populating `asset_pricing_identity.currency` | D7 — the quote is in hand only at price time, and §6 is where it is read |
| A `--force` re-resolve mode | **Built 2026-12-03, as a follow-up to 1b** — `--reresolve-identity --force` re-resolves assets whose identity is not a human's, prints old and new, and never touches a human row. It stays listed here for the reason it exists rather than as outstanding work: O9 decided *no TTL*, so nothing expires, and a wrong resolution would otherwise be permanent (the repair command's default still only fills missing rows) |
| Retiring the bundle's `prices` section shape | the register is `docs/backup-schema/README.md`; independent of the `v2` field bump |

## 13. Landing order

**Four slices. The schema-risky one is last, and identity is recorded before it is consumed.**

**Slice 1a — record identity. SHIPPED 2026-12-02** (`e09db93..b5f91df`). `assets.exchange`,
the ISIN index, `asset_pricing_identity` (§4), `IdentityResolver` + the `openfigi` adapter +
`OPENFIGI_API_KEY`, `lookup.rs` delegating to it, the MIC table, `insert_with_identity` with
resolution in the callers' pre-pass, the bundle `v2` (D10), the repair command, and the 1a
tests (§9). **No read-path change**: nothing that prices today prices differently, so a revert
costs nothing but an unused column and table. What it bought is that the instrument is recorded
correctly and survives a restore — not a change any user can see.

**Slice 1b — consume identity. SHIPPED 2026-12-03** (`a9b2371..27d1789`).
`sync_splits_for_asset`'s signature, the `stats_engine`
translation map, §5.4's call sites, the §5.4 fallback rule, `check_no_symbol_pricing.sh` and its
wiring and mutation test, and the series-equality test. **This is the only part that changes what
an existing user sees**, and it is the only part with a rollback that matters.

**Slice 2 — import and review UI** (§6). Depends on 1a for the resolver and the column; touches
no schema; fills O8/O10.

**Slice 3 — the price-table split**, its own specification (D4). **Landed 2026-12-05** —
`2026-12-03-price-table-split-design.md`, executed through `0009`.

Why this order: 1a can only be wrong in ways a test catches; 1b can put a number on the wrong
instrument, and 1b is the only slice that changes an existing user's numbers. Splitting there
also means the four live open decisions — all of them read-path questions — block only 1b,
instead of blocking the whole change.

**What slice 1a does not buy, plainly.** No user-visible change, and no fix for a report that
fails today (there is none: #101). Its value is that the instrument is recorded correctly, the
recovery path preserves it, and 1b becomes a call-site change against data that already exists.

### 13.1 The repair path, without which 1a only helps new rows

Resolution happens on write, and nothing writes identity after the fact, so every existing asset
would stay unresolved — and the documented recovery path (a bundle) reproduces the same
unresolved row, because identity is deliberately not in the bundle.

**One-shot repair, as a flag on the existing binary** (`cargo run --bin backend_rust --
--reresolve-identity`, following `main.rs:20-22`'s pattern, so it needs no Rocket or OIDC
configuration and no second target):

- **Dry run by default.** Walks assets with an `isin` and no identity row, resolves in batches
  (§5.3), prints `symbol | isin | exchange | outcome | provider_symbol`; writes nothing.
- **`--apply`** writes only `Resolved` outcomes, and **`Ambiguous` rows are printed and left
  alone** — that is a human decision (D3), and a script that guesses is what this design removes.
  A mid-run `RateLimited` prints and skips that item; it does not roll back items that resolved.
- **Idempotent**: `ON CONFLICT (asset_id, provider) DO UPDATE` refreshes `resolved_at`.
- **It reports what it could not resolve and why** (`NoUniversalId`, `UnknownSymbol`,
  `RateLimited`), because a repair script that silently skips is the failure §7 exists to prevent.
- It prints how many assets have **no ISIN at all** and therefore cannot be repaired by it —
  the CSV-imported population — so the operator sees the limit rather than discovering it later.

Run it after 1a deploys, and again after any restore.

## 14. Decisions register

**One question is open — O11**, which is operator work on deploy day rather than code; O8–O10 are
answered below.

| # | Question | Blocks |
| --- | --- | --- |
| O8 | **What `GET /api/assets/lookup` and MCP `lookup_asset` return for `Ambiguous` and `NoUniversalId`.** **ANSWERED 2026-12-03: a `candidates` array.** `symbol`, `name` and `asset_type` became nullable; `Ambiguous` answers 200 with nulls plus the listings the resolver found, on both surfaces, and no longer falls through to Yahoo — that fall-through was the guess. Every other outcome keeps the Yahoo failover, so an unlabelled Yahoo search hit still returns as `Resolved`: a residual guess, left because §2 reuses failover rather than redesigning it. | Built; the picker that consumes `candidates` is slice 2 (O10). |
| O9 | **Resolution cache policy.** **ANSWERED 2026-12-02: no TTL.** A resolution never expires on a timer; `resolved_at` is a display date, not a freshness gate, and nothing reads it for a decision. An automated resolve never overwrites a row with `source='human'` — a human's listing choice outranks the resolver permanently. The consequence, stated rather than discovered: a **wrong** resolution is also permanent until something forces a re-resolve. That is §11's ticker-reuse risk with a named remedy: a `--force` mode on the repair command that re-resolves assets whose identity is not a human's, printing old and new before writing. Not in 1b; it is the smallest thing that makes "no TTL" livable — and it is what got built next (2026-12-03), so the remedy is no longer outstanding while the no-TTL policy itself is unchanged. | Resolved for 1b; `--force` followed and is built. |
| O10 | §6's endpoint: no route named, no batch size, no mid-preview outage behaviour. **ANSWERED 2026-12-05: `POST /api/assets/resolve-identity`.** The route is `backend_rust/src/api_routes/resolve_identity.rs`; the batch is capped at 100 items and an over-cap request is a `422` naming the cap rather than a truncation; a row with no ISIN is an outcome, not a refusal; and an outage is per item — the rows that resolved stay resolved and `provider_status` says `rate_limited` or `down`, so an import is never blocked by a third party. Batches answer from the identity table before the provider, so a re-import of a resolved database costs no request. Built by `2026-12-05-import-identity-resolution-design.md`, which is also where the question of whether the cap is right is carried forward (§11 R1) and where D7's currency work is deferred (§2.3). | Slice 2 — implemented on `feat/import-identity-resolution-spec`, not yet merged. |
| O11 | Who runs `0007`, and the `--reresolve-identity` pass, on the day. | 1a deploy |

**Resolved**, one line each, so a reader can tell the two apart:

| # | Answer |
| --- | --- |
| O1 | Adopted: four slices, 1a/1b split at the read path (§13). |
| O2 | Resolution only — `IdentityResolver`, no `price` (§5.1). |
| O3 | The split is its own spec (D4, §13 slice 3). |
| O4 | Yes, `exchange` round-trips at a `v2` (D10). |
| O5 | `(isin, exchange)`, `uq_assets_portfolio_symbol` stays (D1). |
| O6 | §13.1's repair pass. |
| O7 | Measured: the chain closes for `US0378331005` → `AAPL` → a quote; GTQ1 itself is delisted and was never this defect (§15). |
| O12 | Three specs, four slices, different risk profiles (§13). |
| O13 | A closed position needed a live price — shipped in #101 (§15). |

## 15. Appendix: what `No price for GTQ1` actually was

Kept short because it is a post-mortem of a change that already shipped; the full trace is in
`goldfish_review_report.md`.

The holding was sold on 2022-02-04 and the issuer was delisted in 2023, so the provider 404s the
symbol. The dated report refused anyway, because it demanded a close for an asset with **no open
lot** — and the close it demanded would not have changed a figure: `replay_at` spends
`current_price` only on open lots (`tax_engine.rs:1021-1046`), and `replay()`, which produces
realized P&L, takes no price at all (`tax_engine.rs:670-819`).

**Fixed in PR #101** (`0bb33d3`), which is neither of the two shapes this document had
considered: `replay_at` builds its lots first and returns early when none has quantity, and the
report asks the openness question only after `resolve_close` has already failed. Two
consequences for this document: the motivating case needs no resolver and cannot be used to
demonstrate one (the chain was demonstrated on `US0378331005` instead, O7), and the identity work
stands on latent risk alone.
