# Pricing identity: an asset is an ISIN and a venue, not a ticker

- **Date:** 2026-12-01
- **Status:** Spec under Goldfish review. Round 1 repairs applied; **round 2 applied
  2026-12-02, CF-B1–CF-B8** — three slices with the price-table split in its own spec (D4),
  resolution-only `IdentityResolver` (§5.1), venue through the bundle at a `v2` (D10),
  `(isin, exchange)` uniqueness (D1), the repair script (§13.1), and the positive case
  measured (O7). Not approved for implementation; §14 lists what still blocks it.
  **Justification revised 2026-12-01:** this is latent-risk work, not a bug fix. The defect
  that motivated it turned out to be something else entirely (§15), and it has since shipped
  separately — PR #101, released as `0bb33d3`. It stays open on the operator's explicit call —
  the identity coupling is "a bomb waiting to explode" — and §1's ticker-reuse case is the
  evidence for that, not a rhetorical flourish.
- **Supersedes:** the ordering in `docs/roadmap/pricing-identity.md` — its step 1 (a bad
  ticker must be legible) shipped as #92, and its steps 2–3 are what this design replaces
  with a provider-neutral one.
- **Implementation plan:** not yet written.
- **Review record:** `goldfish_review_report.md` (repo root).

Every claim marked *measured* was run on 2026-12-01 against the code at `a4af2e1`, the
live cluster's manifests, or the public providers. Claims that are inference say so.

## 1. Problem

`assets.symbol` is four things at once: the human's name for a holding, the identity
inside a portfolio (`uq_assets_portfolio_symbol`), the key into `historical_prices`, and
the query string sent to the pricing provider. For a US listing those coincide. For
anything else they do not, and the failure is quiet.

What that costs, on the live app:

- **`GTQ1` has no price because the security is delisted.** This is the finding that
  reframes the document, and it was measured on 2026-12-01 after the first review round,
  against `ES0143416115` — Siemens Gamesa Renewable Energy.
  - Yahoo returns `No data found, symbol may be delisted` for `GTQ1`, `GTQ1.DE`,
    `GTQ1.DU`, `GTQ1.TR`, `GTQ1.F`, `GTQ1.HM`, `GTQ1.BER`, `GTQ1.MU` and `GTQ1.SG` — every
    German suffix, measured. Yahoo's own search for `SIEMENS GAMESA` returns **zero**
    quotes, and its search for the ISIN returns zero quotes.
  - The reason is not a naming problem. Xetra deleted the instrument with last trading day
    **2023-02-17** (Xetra newsboard), and the Spanish exchanges delisted it in 2023 after
    Siemens Energy's squeeze-out. **There is no live listing to resolve to.**
  - So the suffix-guessing "fix" the shape of the bug invites does not exist, and for a
    stronger reason than the first draft claimed: the suffixed form is not a wrong answer,
    it is no answer. But the corollary is worse — **ISIN + venue does not fix this either**.
    No resolver produces a price for a dead security. See O7 and O13.
  - And the naive fallback is actively dangerous, via **ticker reuse**. This is the single
    most instructive measurement in the document, so it is spelled out:
    1. `ES0143416115` is Spanish, so "Spanish ISIN → Madrid → `.MC`" is a reasonable rule.
    2. OpenFIGI still returns `GAM` rows for this ISIN, and it is not wrong: the CNMV
       records the SIBE code changing **`GAM` → `SGRE`** in July 2017 when Gamesa
       Corporación Tecnológica became Siemens Gamesa. Same ISIN, new ticker.
    3. So the `.MC` rule yields **`GAM.MC`** — which Yahoo answers with a 200, a live EUR
       price of €1.385, and a continuous monthly series back to 2016. It is **General de
       Alquiler de Maquinaria, S.A.**, a plant-hire company that took up the freed ticker.
       Its 2016 price of ~€2.17 is the tell: this ISIN traded at €18.05 when it was bought
       out in 2023.
    4. The *correct* Madrid symbol, **`SGRE.MC`, returns `No data found, symbol may be
       delisted`** — measured, as are `SGRE.SM`, `SGRE.WC`, `SGRE.DE`, `SGRE.BE`. Madrid
       excluded the shares effective **2023-02-14**; the last trading day was 2023-02-07 at
       €18.05 (Reuters; BORME).
    So the country-suffix route ends in one of two places: **a different company with a
    green checkmark, or a 404.** Neither is a price. A resolver that reached for "the first
    listing the provider can price" would have valued a dead wind-turbine maker as a live
    machinery lessor. That is §11's dangerous direction, and it is four lines of plausible
    code away.
- **The currency is guessed from a security symbol, twice, and one copy is in the
  frontend.** There are two suffix tables. The backend's `detect_currency`
  (`currency_service.rs:1097-1119`) maps `.DE`/`.F`/`.FR`/`.MC` → EUR, `.L` → GBP, `.T` →
  JPY, `.HK` → HKD, `.SX`/`.SW` → CHF, `.TO` → CAD, `.AX` → AUD, `.K` → KRW, then a
  **substring** test on `USD`/`BTC`/`ETH`, then else **USD**. The frontend's
  `detectCurrencyFromSymbol` (`PortfolioDetail.tsx:25`) is a second, divergent copy — it
  has no `.MC` branch — and it fires on every keystroke of the manual asset form
  (`:501`). `GTQ1` matches nothing in either, so both would call it USD.
  Which copy actually ran matters: the backend one is only consulted when the caller posts
  an empty currency (`services/assets.rs:95-99`), and no in-repo caller does —
  `CsvImportModal.tsx:125` posts a literal `currency: 'USD'`, and `staging.rs:1396-1399`
  falls back to the portfolio's base currency.
  **Checked against the live row, and the guess did not land here: the GTQ1 asset is stored
  `EUR` in a `EUR` portfolio.** So this is a latent hazard with two divergent copies and a
  hardcoded importer default, not the cause of the reported failure, and the first draft of
  this section overstated it as a stored-USD fact. It stays in scope because the mechanism is
  wrong and unowned, not because it broke this holding. A wrong currency *would* be worse than
  a missing price: it produces a number.
- **The universal identifier is already collected and already ignored by pricing.**
  `resolve_isin` (`api_routes/lookup.rs:70`) maps an ISIN to a provider ticker through
  OpenFIGI with a Yahoo search fallback. It is wired to the lookup route and the agent's
  `lookup_asset` tool. `get_price` (`currency_service.rs:612`) takes a `symbol` and uses
  `isin` only for the EODHD branch — which is dead in this deployment, because it needs
  `EODHD_API_KEY` (`currency_service.rs:397`) and there is no `EODHD` anywhere in
  `k8s-titan/apply/` (measured by grep over the whole apply tree; not confirmed on the
  pod's environment).
- **One ISIN is not one listing.** `US0378331005` returns **303** records from OpenFIGI
  (`AAPL/US`, `AAPL/UA`, `AAPL/UC`, …) — measured. The current pick rule
  (`lookup.rs:119-121`) prefers `exchCode == "LX"` for *any* ISIN — the "for LU ISINs"
  in its own comment is intent, not behaviour — and otherwise takes `records.first()`.
  Taking the first of 303 is a coin flip wearing a rule.
- **`historical_prices` stores two unrelated things under one key.** Asset closes and FX
  pair rates share the table, because `get_rate` reaches the pair series through
  `get_historical_prices` and the pair's provider form (`EURUSD=X`) becomes a `symbol`
  row. `fx_symbol` (`currency_service.rs:40`) is Yahoo syntax living in the service
  layer.

## 2. Non-goals

- **`external_ref` fill identity.** Different problem, same table;
  `docs/roadmap/external-fill-id.md` stays open on its own.
- **The `asset_type` `CHECK`.** Blocked on an inventory of live values, not on this.
- **#95** (`sync_splits_for_asset` reporting an outage as a clean sync). Same file,
  different defect, its own branch.
- **Per-user rate limiting** (#35) and any distributed limiter.
- **A route to edit `symbol`.** See §5.4 — the absence of one is load-bearing.
- **Multi-provider failover UX.** Failover already exists in `resolve_isin`; this design
  reuses it rather than redesigning it.

## 3. Decisions

Each decision names what it rejects, because the rejected option is the one the next
reader will reach for. The `Implements:` line says which section realises it, so the two
numbering systems in this document can be walked in either direction.

### D1 — Identity is `isin` + `exchange`; `symbol` is a label

| | lives in | example |
| --- | --- | --- |
| Universal identity | `assets.isin`, `assets.exchange` | `IE00B3YLX788`, `XETR` |
| Human name | `assets.symbol` | `GTQ1` — printed, never queried |
| Provider symbol | `asset_pricing_identity`, derived | `SWDA.DE` |

`exchange` is an **ISO 10383 MIC** (`XETR`, `XMIL`, `XPAR`), not a provider's exchange
code. OpenFIGI answers `exchCode` (`DE`, `US`, `LX`) and Yahoo encodes venue as a suffix
(`.DE`); both are provider dialects of the same fact, and the mapping to them belongs in
the adapters.

*Rejected: ISIN alone as the identity.* It names a fund, not a listing — 303 listings for
one ISIN, measured. Without a venue the resolver can only guess or refuse.

*Rejected: keeping `symbol` as the query and requiring US-style tickers.* That is the
status quo, and it is what produced this document.

**Implements:** §4 (1), §5.4.

**Settled 2026-12-02 (CF-B6): the check becomes `(isin, exchange)`, and the symbol key
stays.**

`services/assets.rs:80-91` refuses any asset whose ISIN already exists in the portfolio
(`SELECT id FROM assets WHERE portfolio_id = $1 AND isin = $2`, then `WriteError::IsinExists`
→ 409), so two listings of one fund cannot be stored today — which D1 requires. The query
gains the venue:

```sql
SELECT id FROM assets
WHERE portfolio_id = $1 AND isin = $2
  AND exchange IS NOT DISTINCT FROM $3
```

`IS NOT DISTINCT FROM` rather than `=`: `exchange` is nullable (a statement may not carry
one), and `= NULL` matches nothing, which would silently allow a second null-venue row with
the same ISIN — the duplicate this check exists to refuse. `WriteError::IsinExists` keeps its
name and its 409; only the predicate widens, so no caller changes.

**No database unique index is added for `(isin, exchange)`, deliberately.** A Postgres
unique index treats NULLs as distinct, so it would allow exactly the duplicate this change is
about — two rows with one ISIN and no venue — while looking like an enforcement. The write
check above *can* express the rule (`IS NOT DISTINCT FROM`), so the rule lives there. If a
future migration wants it in the database, it needs `NULLS NOT DISTINCT`, which is why it is
a decision rather than an oversight.

**`uq_assets_portfolio_symbol` stays.** It is the portfolio-unique key on the *label*, and
the label should still not collide inside a portfolio — two rows called `SWDA` would make
every CSV ambiguous. What changes is only the claim about what `symbol` *means*, not whether
it is unique. §1's "symbol is a label, printed, never queried" is therefore still not true
while this index exists, and the honest statement is the narrower one: **`symbol` is a label
that happens to be unique inside a portfolio; nothing resolves or prices from it.**

### D2 — The provider symbol is derived, never stored on `assets`

No `assets.pricing_symbol` column. Provider coupling lives behind an `IdentityResolver`
seam (§5.1) and in a resolution table that is regenerable and deletable.

*Rejected: `assets.pricing_symbol` (nullable, provider-facing), the roadmap's step 3.*
It works, and it puts a provider's naming scheme into the identity table, which means the
second provider is a schema conversation and the first provider's deprecation is a data
migration. The operator rejected this specifically.

*Rejected: no separate table at all — resolve on every read.* Costs a provider call per
asset per report and loses the human's listing choice on every restart.

**Implements:** §4 (2), §5.

### D3 — Venue from the statement; a human picks when it does not disambiguate

`assets.exchange` is filled from the broker statement when the statement carries a venue.
When it is absent, or when `isin + mic` still does not narrow to one listing, the resolver
returns `Ambiguous(candidates)` and the import review asks a human to choose once. The
choice is stored with `source = 'human'`.

*Rejected: a better heuristic.* `lookup.rs:119-121` is deleted, not improved. "Prefer the
Luxembourg exchange" is a guess about a fund's domicile dressed as a rule about where it
trades, and the fallback is `records.first()`.

**Implements:** §4 (2) `source`, §5.2, §6.

### D4 — Price series belong to the asset; FX is separated out — in a later spec

**Decided, and deliberately not in this change.** `historical_prices` should split into
`asset_prices` (per `asset_id`, tenant-owned) and `fx_rates` (currency pair, global market
data). That remains the end state and the reasoning below is why. What changed is *when*:
the split carries the only `DROP TABLE`, the only restore remap and the only new CASCADE
semantics in the plan, and it delivers no user-visible change. Putting it first meant the
riskiest migration went first and bought nothing; putting it in the same spec meant a
document whose schema section carried the whole rollback risk, reviewed alongside a
resolver that carries none of it.

So this spec ships the resolver and the read/write switch against the tables that exist,
and the split gets its own specification (§13 slice 3). §4 records the two facts that
specification inherits.

*Rejected: keeping one symbol-keyed table and adding a join.* The shared-table hazard
stays, and `allow_price_restore` stays fail-closed forever for a reason that is an
accident of the key. `backup/mod.rs:74-76` says it outright: *"historical_prices has no
owner_id, so writing it is a tenant writing market data every other tenant's dated
reports read."*

*Rejected: a shared series with a join table, to avoid row duplication.* Duplication is
real — price rows are the bulk of the database — and it is a cost at the scale of this
deployment that nobody will observe. The roadmap's own reasoning for re-keying
(`pricing-identity.md` step 2) is that any identity added after a string key walks into
the detach-on-rename trap; per-asset rows make that trap unreachable rather than rarer.

*Rejected: the roadmap's smaller move — add `asset_id` to `historical_prices` in place,
keep one table.* It delivers §5.4's `asset_id` reads without the FX split, the restore
remap or the CASCADE change, and it is the honest cheaper option. It is rejected only
because it leaves asset closes and FX pair rates in one table, which is a separate defect
with a separate risk profile — and that argument is open in §14.

**Not implemented here.** The split's own spec inherits this section's reasoning, §4's
two recorded consequences, and §12's deferral of the restore remap. **Refusal:** any change
to `historical_prices` in this change.

### D5 — FX rates are not backed up (a constraint on the later spec)

They are re-fetchable market data, and **this is already the behaviour**: `export.rs:180-212`
builds the exported symbol set from the portfolio's holdings (`symbols.insert(a.symbol.clone())`
at `:199`), so pair rows are never in a bundle today. The split must keep it that way and make it
explicit rather than incidental.

*Rejected: exporting `fx_rates` as market data.* It would be the one bundle section that
is global rather than owned, which is exactly the hazard `backup/mod.rs:73-75` names, and
it buys nothing a re-fetch does not.

**Inherited by the split's spec.** It changes nothing here: `export.rs` already excludes pair rows, and this change adds no price storage.

### D6 — Resolutions are cached in their own table, with provenance

`asset_pricing_identity` records what was resolved, for which provider, and **why**
(`source`). Without provenance, a wrong listing is indistinguishable from a right one
three months later.

*Rejected: a column on `assets`.* See D2. *Rejected: an in-process cache.* It does not
survive a restart, and a restart is a deploy.

*Open:* provenance without a correction path makes a wrong listing legible, not fixable.
§14 carries the re-resolve policy as an open decision.

**Implements:** §4 (2).

### D7 — Currency comes from the resolved quote

The quote that produced the price carries a currency; that is the proposal the review UI
shows. `detect_currency` is demoted to a last resort when no provider answer exists, and
it is never silently stored — the same rule as D3: a guess is a proposal, not a value.

*Rejected: a better suffix table, or fixing only the backend copy.* There are two copies
and they already disagree (§1); either fix reaches the same drift. The cheaper mechanism is
to parse `meta.currency`, which Yahoo's chart envelope already returns and the app does not
read.

*Open:* the frontend copy at `PortfolioDetail.tsx:25` and the importer's literal
`currency: 'USD'` (`CsvImportModal.tsx:125`) must both go, or D7 ships and the latent hazard
survives. Neither is what mispriced GTQ1 — that row is `EUR` and always was (§15) — so D7 is
hardening, not the fix for the reported failure. See §6.

**Implements:** §4 (2) `currency`, §6.

### D8 — The import carries `isin` and `exchange`

The browser CSV importer maps exactly `['date','symbol','type','quantity','price','fee']`
(`CsvImportModal.tsx:235`) — it has **no ISIN column at all**. Both become mappable
columns. `ProposalAsset` gains `exchange` as `#[serde(default)]`, so every payload that
does not send it stays valid — the ordering that lets a wire change land before any
client depends on it. `ProposalAsset` is `deny_unknown_fields` (`protocol.rs:55`), which is
what makes that ordering load-bearing: a client cannot send the field before the backend
accepts it.

*Rejected: changing only `ProposalAsset`.* The CSV importer does not use it —
`CsvImportModal.tsx:118-126` posts `AssetCreate` (`schemas.rs:55-63`, which already
carries `isin`) straight to `POST /api/portfolios/<id>/assets`. `AssetCreate`, `AssetOut`
and `services::assets::insert`'s explicit column list all need the field too, or the CSV
path cannot supply the identity D1 is built on.

**Implements:** §6.

### D9 — Migration `0007` is small and additive, even though the deployment is nukable

The operator can drop the database and reimport, which removes the audit-before-applying
ceremony the roadmap demanded. It does not remove:

- `sqlx::migrate!` running at startup, so a migration that raises is a crashloop;
- per-migration checksums, which make `0001_init.sql` immutable — editing it would pass a
  nuke-and-rebuild and break every database that already applied it, including CI's
  service database and the one `cargo test` creates per test (`src/test_db.rs`);
- the `.sqlx/` prepare cache (§8), which the image builds from with no database in reach.

What it removes is the *backfill*, because slice 1 moves no data: it adds a nullable column,
an index and a new empty table (§4). A nukable deployment is why that is acceptable — but the
migration still has to be correct on a **populated** database, because CI's service database
and every test database are populated by the time later migrations apply. So `0007` is
additive and total: it creates the objects and touches no row.

*Rejected: bundling the price-table split into `0007`, so there is one migration.* One
migration would carry the `DROP TABLE`, the FX predicate judgement and the `RAISE` guard
beside a nullable column, which is three risk classes under one checksum — and a checksum
cannot be partially rolled back. The split gets its own migration in its own spec (D4).

**Implements:** §4, §8.

### D10 — `exchange` round-trips through the backup, which costs a `v2`

`BundleAsset` (`docs/backup-schema/v1.json`) lists `asset_type`, `currency`, `isin`, `name`,
`ref`, `sector`, `symbol`, `transactions` and sets `additionalProperties: false`, so a venue
is **dropped by a restore today** — silently, because the field was never in the format.

That is not a cosmetic gap. `docs/backup-schema/README.md` makes the documented recovery path
for this app a bundle: an identity that does not survive one is not an identity, however well
it is stored in `assets`. And the versioning policy is explicit that a field added to the
format needs `vN+1.json` plus a `vN -> vN+1` upgrader — so this is additive storage with a
non-additive *format* consequence.

**Decided: take the `v2`.** `exchange` becomes a nullable `BundleAsset` property;
`docs/backup-schema/v2.json` is generated; `ACCEPTED_VERSIONS` gains `v2` and keeps `v1`;
`restore.rs` gains a `v1 -> v2` upgrader that leaves `exchange` null; the schema drift guard
pins the new artifact; `accepted_versions_are_exactly_v1` becomes
`accepted_versions_are_exactly_v1_and_v2`. `collect()` emits the venue and the restore path
writes it.

*Rejected: ship slice 1 without it and let a restore drop venues.* It would make two assets
that differ only by listing indistinguishable after a round trip — which is the one
distinction this whole design exists to create, lost at the moment the operator needs it
most.

*Rejected: put `exchange` in the bundle without bumping the version.* `additionalProperties:
false` means a `v1` bundle carrying the field is invalid, and accepting it would let a
`v1` claim a shape it never had. The policy's test is exactly this case.

**Implements:** §9 (the round-trip test), §13 slice 1.

## 4. Target schema

**Slice 1 is additive.** Nothing is dropped, renamed or re-keyed, so it applies to a live
database while the old binary is still serving (§10).

```sql
-- (1) The venue. Nullable: a statement may not carry one, and an asset with no ISIN has
-- nothing to resolve from anyway. ISO 10383 MIC, stored uppercase. The CHECK is the cheap
-- half of write-boundary validation; rejecting a MIC the resolver has no mapping for is
-- the other half (§5.2).
ALTER TABLE assets ADD COLUMN exchange TEXT NULL
    CHECK (exchange IS NULL OR exchange = upper(exchange));

-- The resolver is keyed on ISIN and there is no index on it today.
CREATE INDEX assets_portfolio_isin ON assets (portfolio_id, isin);

-- (2) Derived, regenerable, deletable. NOT identity: deleting rows costs lookups, not data.
-- asset_id is BIGINT to match assets.id, which is BIGINT GENERATED ALWAYS AS IDENTITY
-- (0001_init.sql:50). Postgres does allow an INTEGER FK onto a BIGINT key (cross-type
-- integer equality exists), so an INTEGER here would apply cleanly and then be unable to
-- hold an id above 2^31 — a latent overflow, not a migration failure. Match the type.
-- provider names whose dialect provider_symbol is written in; adding one is an ALTER
-- on this CHECK, which is the point of naming it here rather than in a comment.
CREATE TABLE asset_pricing_identity (
    asset_id        BIGINT NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    provider        TEXT   NOT NULL CHECK (provider IN ('yahoo', 'openfigi')),
    provider_symbol TEXT   NOT NULL,
    source          TEXT   NOT NULL
                    CHECK (source IN ('isin+venue', 'isin-unique', 'human')),
    currency        TEXT,               -- the quote envelope's currency, D7
    resolved_at     DATE   NOT NULL DEFAULT (now()::date),
    PRIMARY KEY (asset_id, provider)
);
```

Every provider symbol is written by the resolver, so the `provider` CHECK lists the
resolvers that exist: `openfigi` resolves, `yahoo` is where the resulting symbol is spent.
An `eodhd` row would name a credential no deployment sets (§1), which is why there is no
`eodhd` adapter and no `eodhd` value here (CF-B3).

**What this schema deliberately does not touch: the price tables.** `historical_prices`
keeps its `(symbol, date)` key. Slice 1 makes the price path *correct* by querying the
**resolved provider symbol** instead of `assets.symbol` (§5.4); it does not change how
prices are stored. The split into `asset_prices` + `fx_rates` — with its backfill, its
`RAISE` guard, its restore remap, its CASCADE change and the only `DROP TABLE` in the plan —
is **its own specification with its own rollback** (D4, §13 slice 3).

Two facts that specification inherits, recorded here so they are not rediscovered:

- Its backfill must join on `asset_pricing_identity.provider_symbol` **as well as**
  `upper(assets.symbol)`. Prices written after slice 1 are keyed by `SWDA.DE`, not by the
  human label `GTQ1`, so a backfill that only matches the label strands every post-slice-1 row.
- FX pair rows are already excluded from bundles (`export.rs:180-212` builds the symbol set
  from holdings), so the split must *keep* that true rather than introduce it.

## 5. The resolver

### 5.1 Shape — resolution only, and a seam the repo would accept

**Settled 2026-12-02 (CF-B2): the trait covers resolution and nothing else.** It is named
`IdentityResolver`, not `PriceSource`, and it has no `price` method.

```rust
/// Resolution only. Pricing keeps its existing socket seam (`src/test_provider.rs`, injected
/// through `base_url` and enforced by `check_pricing_seam.sh`), because a trait mock there
/// would bypass URL building and response parsing — which is the code that actually failed.
#[async_trait]
pub trait IdentityResolver: Send + Sync {
    /// Resolve a batch. Order matches the request; one outcome per query, never a guess.
    /// A transport failure is per-item (`ProviderDown`/`RateLimited`), not a whole-batch
    /// `Err`: one rate-limited job must not discard the items that resolved.
    async fn resolve_many(&self, batch: &[ResolveQuery<'_>]) -> Vec<ResolveOutcome>;

    /// Which provider this resolver writes rows for, so the write path can key
    /// `asset_pricing_identity` without knowing the adapter.
    fn provider(&self) -> &'static str;
}

pub struct ResolveQuery<'a> { pub isin: &'a str, pub mic: Option<&'a str> }
```

`ResolveOutcome` is §7's taxonomy, one variant per row: `Resolved { provider_symbol,
currency }`, `Ambiguous(Vec<Candidate>)`, `NoUniversalId`, `UnknownSymbol`, `ProviderDown`,
`RateLimited { retry_after: Option<Duration> }`. Three consequences worth naming:

- **No name collision.** `schemas::PriceSource` (`schemas.rs:351`, `Database`/`Provider`)
  keeps its name and its place in the OpenAPI components. The file that needs both is
  `analytics.rs`, and only one of them is a trait.
- **Batching is in the signature from the start**, because §5.3's rate limits are the reason
  this seam exists and a single-ISIN method would be retrofitted immediately.
- **No FX, no splits, no windows, no write-back.** Those belong to the price path, which
  keeps the shape it has: `get_price`, `get_historical_prices` and `get_rate` take symbols
  and windows, read the database first and persist what they fetched. Pushing them behind
  this trait was the mistake the sketch made; §5.4 now records that the FX rows are
  untouched by slice 1 at all.

The write-back is the caller's job, not the trait's: `services::assets` resolves on save and
writes `asset_pricing_identity` inside the same transaction as the asset row, so a resolver
that later changes shape cannot leave a half-written identity behind.

**What is still open (§14 O2, O8, O9):** whether `openfigi` is the only adapter shipped
(yes in slice 1), what the REST and MCP surfaces do with `Ambiguous` and `NoUniversalId`,
and the cache's re-resolve policy. The shape above does not depend on those answers.

`fx_symbol`'s `EURUSD=X` does **not** move: it is existing behaviour in
`currency_service.rs:40`, the pair's provider form stays in `historical_prices` until the
split (D4), and nothing in slice 1 writes or reads a pair differently.

### 5.2 The venue mapping is a standard, not a guess

A MIC, a provider suffix and an exchange code are three vocabularies for one venue, and the
cross-reference between them is published, finite and testable. This is the line between this
design and `detect_currency`: `detect_currency` infers a venue from a *security symbol*,
which contains no such information; the adapter maps a *venue the human stated* between two
vocabularies for it. The mapping table is checked in — a few dozen rows covering the venues
this deployment's statements can produce, unit-tested, no network at request time.

**The first draft's worked example was invented and is withdrawn.** It read
`MIC XETR → Yahoo .DE → OpenFIGI exchCode DE`. Measured against `ES0143416115`, OpenFIGI
returns **no row with `exchCode == "DE"` at all**, and the two `GTQ1` rows carry `GD` and
`TE`; OpenFIGI's own published exchange-code list gives `GD` as Düsseldorf SE, `GF` as
Frankfurt SE, `GB` as Berlin SE and `GE` as "XETRA EU Stars". Which code is Xetra proper is
**not established here**, and guessing it in prose is the same error in a lab coat. The table
must be built from OpenFIGI's published exchange-code list
([openfigi.com/about/exchange-codes](https://www.openfigi.com/about/exchange-codes),
downloadable as CSV) and reviewed row by row, not written from intuition about suffixes.

**Measured 2026-12-02, and it changes what the table has to do.** OpenFIGI's `/v3/mapping`
response for `US0378331005` returns 303 listings and the fields `figi`, `name`, `ticker`,
`exchCode`, `securityType`, `marketSector`, `shareClassFIGI`, `securityDescription`,
`securityType2`, `compositeFIGI` — **no `micCode`.** So a resolver keyed on MIC cannot simply
read the venue back out of the mapping response: the MIC→`exchCode` table is the hop, it is
load-bearing rather than cosmetic, and it is the reason CF-B4's "a dozen or two rows, checked
by hand" is a *requirement* rather than a preference. The same response is why one ISIN with no
venue is unanswerable: 303 rows, one ticker, and no rule inside the payload that picks the one
the user meant.

That CSV also settles the regeneration question: the rows come from a **downloaded
artifact**, not from calling `/filter` at build time — which §5.3 measures at 5
requests/minute anonymous, so a live generator would be rate-limited by the table it feeds.
The rows are hand-checked and reviewed like code, and an unknown MIC is refused at the write
boundary rather than stored — the repo's own rule, prefer refusing at the write boundary to
rewriting what is stored.

### 5.3 Batching, because a reimport must survive the rate limit

Measured limits, per 60-second window, per key or per IP without one
([openfigi.com/api/documentation](https://www.openfigi.com/api/documentation),
[overview](https://www.openfigi.com/api/overview)):

| | no key | free key |
| --- | --- | --- |
| `/mapping` requests | 25/min | 250/min |
| jobs per `/mapping` request | 10 | 100 |
| `/search`, `/filter` | 5/min | 20/min |

No daily cap is published — which is absence of a published cap, not absence of a cap, and
the limit is per-IP against one node egress address shared with the live lookup route and
the agent's `lookup_asset` tool. `openfigi_lookup` today posts **one job per request**
(`lookup.rs:87`), so a 300-asset reimport is 300 requests — twelve minutes at the
anonymous limit, and a 429 well before that if anything else is asking. Three changes:

- batch ISINs, 10 per request without a key and 100 with one;
- read `OPENFIGI_API_KEY` from the environment, mirroring how `EODHD_API_KEY` is read at
  `currency_service.rs:397`, and stay anonymous when it is unset. §10 makes the Secret a
  deployment step, because a key nobody sets buys nothing and §1's own evidence is that an
  env-read key is how EODHD ended up dead;
- **a 429 must not fall through.** Today `lookup.rs:102-106` maps *any* non-2xx — 429
  included — to `None`, and `resolve_isin` then falls through to a Yahoo search per ISIN.
  A rate-limited 300-asset reimport therefore becomes 30 failed batch calls followed by up
  to 300 Yahoo searches, each reported "not found" rather than "rate limited". Resolution
  needs a `RateLimited` outcome, a backoff honouring `Retry-After`, and a rule that a 429
  is terminal for that call rather than a reason to ask a different provider.

Yahoo's search-by-ISIN fallback stays one-per-request, **but it is not the safety net this
document assumed.** Measured 2026-12-01: `US0378331005` → one quote (`AAPL`, NASDAQ), while
`ES0143416115` → `quotes: []`. The fallback answers for US listings and returns nothing for
the European one that motivated the spec, so it cannot be the reason a batch is allowed to
skip OpenFIGI.

### 5.4 What stops using `symbol`

Two columns, because the change is now sliced: **"This spec"** is what slice 1 does — the
right instrument, in the table that exists — and **"Split spec"** is what the later price-table
change does to the same line.

| Site | Today | This spec | Split spec |
| --- | --- | --- | --- |
| `analytics.rs:187` | current price by `asset.symbol` | resolved provider symbol | keyed by `asset_id` |
| `analytics.rs:880`, `:899` (`resolve_close`) | window read and provider fetch by symbol | resolved provider symbol | `asset_prices` read by `asset_id`, fetch by resolved symbol |
| `analytics.rs:1013` | the dated report's per-asset close, `resolve_close(…, &asset.symbol, …)` | resolved provider symbol | unchanged from this spec |
| `analytics.rs:991` | **FX** prefetch: `fx_symbol(asset, base)` | unchanged (already a currency pair) | `fx_rates` by currency pair |
| `stats_engine.rs:139`, `:154`, `:195` | series and current price by symbol | resolved provider symbol | `asset_prices` by `asset_id` |
| `currency_service.rs:535` (`get_rate`) | pair series by `fx_symbol` string | unchanged | `fx_rates` by currency pair |
| `currency_service.rs:612`, `:621` (`get_price`) | provider call and cache read keyed by symbol | resolved provider symbol | `asset_id` for the read |
| `currency_service.rs:767`, `:904` (`cache_price`, split insert) | **writes** keyed by symbol | resolved provider symbol | keyed by `asset_id` |
| `currency_service.rs:1027` (split sync) | chart URL built from `asset.symbol` | resolved provider symbol | unchanged |
| `backup/export.rs:331` (`prices_for`) | `SELECT … FROM historical_prices WHERE symbol = $1` | resolved provider symbol | `asset_prices` by `asset_id`, emitted under the asset's label |
| `backup/restore.rs:394` | `INSERT INTO historical_prices (symbol, …)` | emitted under the label it was exported as | `asset_id` resolved from the bundle (see §11) |

The FX rows are deliberately unchanged in this spec, and that is a consequence of slicing
rather than a judgement about them: the pair is already spelled in currency codes by
`fx_symbol`, so switching an asset to a resolved symbol does not touch it. The `fx_rates`
table and the `get_rate` signature change travel with the split, where they can be reviewed
against the FX backfill that has to agree with them.

**One thing slicing buys here.** `get_price` and `get_historical_prices` keep their
signatures — a symbol string — because this spec only changes *which* symbol is passed. The
two-parameter `asset_id` + provider-symbol change, and the `stats_engine`
`HashMap<String, Decimal>` refactor that goes with it, both move to the split. Slice 1 is
therefore a call-site change, not an API change.

Split sync is the third site with this disease and the one most likely to be missed: it
silently finds no splits for any asset whose broker ticker Yahoo does not know, and #95
means it currently reports that as "all caught up".

**No route *updates* `symbol`.** Create and restore both write it; nothing rewrites it.
`PATCH /api/portfolios/<pid>/assets/<aid>` updates `currency` and nothing else
(`AssetUpdate` is one field, `schemas.rs:129-131`; the write is `transactions.rs:80`). That
is not an omission to fix here: with prices keyed by `asset_id` a rename can no longer
detach history, but a rename would still invalidate a resolution and a human's listing
choice for no benefit. Adding a symbol-editing route is a separate decision with this
document as its prerequisite — and §14 carries the harder version of the same question:
with no route writing `isin` or `exchange` either, there is no path that repairs the row
that motivated the spec.

## 6. Import path and the review UI

Per asset, the preview shows:

- the **resolved provider symbol** and the rule that produced it (`ISIN + venue`,
  `ISIN unique`, or `human choice`) — a resolution the user cannot see is a guess with
  extra steps;
- a **listing picker** when the resolver returns `Ambiguous`;
- the **currency from the resolved quote**, editable;
- a **priceability verdict**, naming the symbol it tried.

The currency work is bigger than "replace `detect_currency`", because the backend table is
not the live path (§1). Three sites, all of them: the importer's literal
`currency: 'USD'` (`CsvImportModal.tsx:125`), the form's keystroke guess
(`PortfolioDetail.tsx:25`, applied at `:501`), and the backend fallback
(`services/assets.rs:95-99`). The cheapest mechanism is to parse `meta.currency` from the
chart envelope Yahoo already returns and the app already discards.

The CSV importer gains `isin` and `exchange` as mappable columns, and the field has to
travel the whole create path — `AssetCreate`, `AssetOut`, and the explicit column list in
`services::assets::insert` — not only `ProposalAsset`, which the CSV importer does not use.
An asset with neither an ISIN nor a resolvable ticker is not silently created: it is
`NoUniversalId`, and the import says so before anything is written.

**Unspecified, and it is the section an implementer cannot work from:** every item in this
list needs a server round trip per asset, and no endpoint is named, no batch size is set
against the 25/minute anonymous limit, and no behaviour is defined for a provider that goes
down mid-preview. §14 carries it.

## 7. Failure taxonomy

`#92`'s split — `NoData` ("we asked, there is nothing") versus `ProviderUnavailable` ("we
could not ask") — is the foundation, and it is not free to rename:
`PricingError::{NoData, ProviderUnavailable}` is matched exhaustively at five call sites,
so any new outcome is a mapping exercise against that enum, not a replacement of it.

| Outcome | Meaning | Import | Dated report | REST lookup | MCP `lookup_asset` |
| --- | --- | --- | --- | --- | --- |
| `Resolved` | one listing, priced | proceed | normal | 200 | result |
| `Ambiguous(candidates)` | ISIN (+venue) left a choice | picker | — | **unspecified** | **unspecified** |
| `NoUniversalId` | no ISIN, nothing to resolve | refuse, name the asset | — | **unspecified** | **unspecified** |
| `UnknownSymbol` | provider has never heard of it | refuse, name the symbol | 422 via the existing `missing.add_price()` | 404 today | `not_found` today |
| `ProviderDown` | could not ask | 503, retryable | 503 | **unspecified** | **unspecified** |
| `RateLimited` | asked, told to come back | backoff, then retry | 503 + `Retry-After` | **unspecified** | **unspecified** |

`UnknownSymbol` must never be reported as `ProviderDown` — that is the inversion #92
removed, and the pre-flight check is only honest because that distinction exists.

The empty cells are a real gap, not a formatting shortcut. `GET /api/assets/lookup`
returns `AssetLookupResult { symbol, name, asset_type }` with 200/400/404 and has no field
carrying candidates; the MCP tool has no picker and answers `refused("not_found", …)`.
Deleting the pick rule at `lookup.rs:119-121` without deciding these cells changes a
documented route and an agent tool as a side effect. §14 carries it.

## 8. `.sqlx` prepare cache

The mechanism is worth stating exactly, because the wrong mental model — "it will be
invalidated for me" — is what leads to skipping the regeneration. `.sqlx` entries are keyed
by **query text** and are never re-validated in offline mode: a leftover
`SELECT … FROM historical_prices` keeps compiling from a stale entry after the table is
gone. What actually catches it is `cargo sqlx prepare --check` run against a database that
has already applied `0007`.

The procedure, in order — the order is the substance:

1. bring up the database and **export** the URL `scripts/dev-db.sh` prints (it prints it;
   nothing sources it), with `--no-dotenv`, which is what CI uses deliberately;
2. `sqlx migrate run`, so the schema is at `0007`;
3. **the code edits** — every `historical_prices` read and write gone, `models::Asset`
   carrying `exchange`. `cargo sqlx prepare` compiles the macros, so a leftover `SELECT *`
   against the dropped table fails here. This is why the schema, the model and the call
   sites are one commit;
4. delete `.sqlx/` and regenerate wholesale rather than editing entries —
   `check_sqlx_cache.sh` only *warns* about stale entries, and its header names the prune
   procedure as a delete;
5. `cargo sqlx prepare -- --all-targets`.

Two CI-diffed artifacts sit outside the eleven backend gates and will fail without them:
`docs/openapi/openapi.json` (which `models::Asset` and `AssetOut` change) and
`frontend/src/types/api.d.ts`, regenerated by `npm run generate-types`.

The Dockerfile builds with `SQLX_OFFLINE=true` from that cache, so a stale cache ships a
binary compiled against a schema that no longer exists.

## 9. Verification gates

All eleven backend gates from `AGENTS.md`, in CI's order, plus the OpenAPI and
backup-schema artifact diffs, plus:

**Existing gates and tests that break, and must be edited in the same commit:**

- `check_migrations.sh` **gains** pins, and loses none: `asset_pricing_identity`'s columns
  and its `(asset_id, provider)` PK are added to the header's table count and `want` lines.
  The `historical_prices` pins (`want historical_prices symbol|date|close_price`, the three
  `want_notnull` lines at `:366-371`, and `(symbol, date)` as an ON CONFLICT target at
  `:12`) **stay exactly as they are**, because that table is untouched here. The pin rewrite
  belongs to the split's spec.
- `tests/foreign_keys_test.rs:100` asserts exactly six FKs and none cascading. This change
  adds a **seventh, cascading** one (`asset_pricing_identity` → `assets`), so the test is
  rewritten to name it and say why a derived, regenerable table may cascade where the six
  hand-written ones may not — not deleted.
- **`tests/common/mod.rs`'s `seed_price(symbol, …)` does not change.** That is the whole
  benefit of leaving the price tables alone: the helper that nearly every pricing test seeds
  through keeps its signature, including the callers that seed a symbol with no asset row at
  all (`pricing_outage_test`'s deliberately missing ticker).

**New:**

- **`scripts/check_no_symbol_pricing.sh`** — with a literal predicate, not a description.
  It fails where a **price or rate call is given `asset.symbol`** instead of the resolved
  provider symbol from `asset_pricing_identity` (§5.4 is the inventory it enforces), prints
  what it inspected, and fails rather than skips when it inspected nothing. The pattern it
  needs today is the argument at the §5.4 call sites; the `format!` URL at
  `currency_service.rs:1025-1028` is *not* it, because that layer already takes a symbol
  parameter and cannot know which one it was handed.
  Its second half — "no read of a price table keyed by a symbol" — becomes executable only
  after the split, when those tables stop having a `symbol` column; write it now and let it
  pass vacuously, or leave it to the split's spec. Say which in the PR.
- **A mutation test for that gate** (`tests/access_gate_test.rs` is the precedent) running
  the real script against a throwaway tree containing the one bad pattern, asserting the
  exact failing output.
- **Hermetic resolver tests.** The resolver seam is what has no test path today —
  `lookup.rs:88` hardcodes the OpenFIGI URL and there is no injection point. A fake covers
  `Ambiguous`, `UnknownSymbol`, `ProviderDown` and `RateLimited` without a network. The
  *price* path already has its seam: `src/test_provider.rs`, injected through `base_url`
  and enforced by `check_pricing_seam.sh`. (An earlier draft of this section cited
  `docs/superpowers/reviews/2026-11-05-sell-pnl-breakdown.md` open item #1 as an unclosed
  gap in the FX path. It is wrong twice: the item is about fixtures being all USD-into-USD,
  and it was **Discharged 2026-11-09** by `tests/fx_pricing_test.rs`.)
- `check_pricing_seam.sh` does not watch the new resolver client — it greps for
  `CurrencyService::new()` outside `main.rs`, so a resolver constructing its own HTTP client
  walks through a door the existing gate does not. Extend it to that constructor.
- **A round-trip test for `exchange` through the backup bundle** (D10). Export a portfolio
  whose asset has a venue, restore it, and assert the venue survives — today it does not,
  because `BundleAsset` has no such field. Plus a `v1` fixture restored through the
  `v1 -> v2` upgrader, asserting the venue comes back null rather than the restore failing.
  Both are bundle-version tests, so they live beside the existing version tests and go red
  the moment `v2` is forgotten.
- **`accepted_versions_are_exactly_v1` is rewritten** to
  `accepted_versions_are_exactly_v1_and_v2`. It exists to fail when a version is added
  without being declared, which is the mistake this slice can make.
- **A test for the repair script's two properties that can be tested without a live
  provider**: a dry run writes no row (assert `asset_pricing_identity` is empty afterwards),
  and `--apply` writes exactly the rows the dry run printed, leaving an `Ambiguous` row
  untouched. Both take the resolver fake, so they belong with the hermetic resolver tests
  above rather than in a shell-gate test.

**Gates that belong to the split's spec, not this one:** the `migration_type_check` half of
`0007`, the backfill fan-out/drop/guard cases, the `price_uniqueness_test` rewrite, and the
`seed_price` signature change. They are listed here only so a reader who remembers them from
an earlier draft knows they moved rather than vanished.

## 10. Deployment

**Slice 1 has no data migration.** It adds a column, an index and a table; it drops nothing
and re-keys nothing. The old binary keeps reading `historical_prices` on every price path
while the new one is rolled out, so there is no window between migrating and deploying in
which the running service is broken. The image roll still costs a brief restart — the live
deployment is `Recreate` with `replicas: 1` (measured on titan 2026-11-15, recorded in the
**separate** `k8s-titan` repository: `k8s-titan/apply/50-apps/portfolio-prism/`; nothing
under this repo's own `k8s/` is applied by anything, see `k8s/README.md`) — and that is the
same restart every deploy pays.

The disposable-rollout option stays available and is now optional rather than required:
drop the database, apply the migration on an empty schema, reimport. Who runs it is still
undecided (§14 O11), and it is smaller than it was, because there is no backfill to trust.

Back up anyway before applying: `pg_dump`, even though the DDL is additive. CNPG does a base
backup at 03:00 with WAL archiving
(`k8s-titan/apply/30-databases/postgres-backup.yaml`), so recovery to yesterday is already
available, but a dump is free.

If `OPENFIGI_API_KEY` is wanted, adding it to the `portfolio-prism-secrets` Secret is a
deployment step in `k8s-titan`, not a code change — and §1's own evidence about
`EODHD_API_KEY` is why an env-read key that nobody sets is a dead branch, not a fallback.

**The split's deploy is the opposite shape** and must not be described by this section: it
drops `historical_prices`, which the still-running old binary reads on every price path, so
it has a genuine outage window between migration and roll and needs its own runbook.

## 11. Risks

- **Ticker reuse: a stored `provider_symbol` can silently come to mean a different
  company.** `GAM` on Madrid was this ISIN until 2017 and is a different issuer today (§1).
  The design caches resolutions indefinitely (O9), so a resolution that was right when it
  was made can become wrong with no signal at all — the same class of failure as the
  `historical_prices` detach-on-rename this spec exists to kill, arriving through the new
  table instead. Mitigation is not a better mapping; it is storing the FIGI (which is
  per-listing and never reused) alongside the provider symbol, and re-checking the resolved
  name against the asset's name on read.
- **Both resolvers down.** Nothing new can be resolved. Mitigated by the cache being
  persistent (a resolution made once survives a restart) and by `source='human'` remaining
  available as a manual path. The same persistence is why a **wrong** resolution is
  permanent: nothing in this design expires or re-resolves a row. §14.
- **The MIC table goes stale or is wrong for a venue.** A wrong mapping produces
  `UnknownSymbol`, which is loud, not a wrong price. The dangerous direction — a mapping
  that resolves to a *different real listing* — is caught by the review UI showing the
  resolved symbol before anything is written. A MIC with **no row at all** is a third case
  and has no outcome in §7 yet; it currently collapses into `UnknownSymbol` and should name
  the MIC it tried.
- **Row growth, and request growth.** Per-asset price rows duplicate a shared symbol across
  assets and owners — bounded by holdings × history, noise at this scale. The less obvious
  cost is calls: `get_price` caches by symbol today, so N assets sharing a label cost one
  provider call; keyed by `asset_id`, each is its own cache row and its own outbound
  request, on a path `analytics.rs:169-172` describes as hit on every portfolio open.
- **Restore maps bundle symbols to `asset_id`, and the bundle cannot disambiguate.**
  `restore.rs:301` iterates **every** portfolio in the bundle, `bundle.prices` is flat and
  carries no portfolio attribution, and the repo explicitly permits one symbol in two
  portfolios ("the same security in two portfolios is the ordinary case"). So one
  `BundlePrice` maps to N asset ids by design. The rule must be stated — fan out to every
  asset in the portfolios being restored, and nothing outside them — and pinned by a test.
  `uq_assets_portfolio_symbol` guarantees uniqueness *within* a portfolio and is the wrong
  guarantee to cite for a flat cross-portfolio list.
- **`asset_prices` has no `owner_id` — a risk the split's spec owns, not this one.**
  Ownership would become transitive:
  `asset_id → assets.portfolio_id → portfolios.owner_id`. D4 quotes `backup/mod.rs:73-75`'s
  "no `owner_id`, so writing it is a tenant writing market data every other tenant's dated
  reports read" as the accident this removes — but nothing here proves the new table's
  ownership to `check_access_gate.sh`, which has never had to see a transitive join. That
  is an unclosed security claim, not a formatting nit.
- **`ON DELETE CASCADE` deletes history with the asset**, and `restore.rs:278`'s replace-mode
  `DELETE FROM assets` would cascade price history even when `apply_prices` is false. See
  §4's notes; both are open.

## 12. Explicitly deferred

Only what §2 does not already say.

| Item | Why |
| --- | --- |
| `asset_type` `CHECK` | needs `SELECT DISTINCT asset_type` across live databases first |
| A route to edit `symbol` | §5.4; needs this shipped first |
| Retiring the bundle's `prices` section shape | the version register is `docs/backup-schema/README.md`; whether `exchange` round-trips through it is O4 below |

The bundle is worth a sentence here because it is the one deferred item with a live
consequence: `export.rs:180-212` builds its symbol set from holdings, so pair rows were
never in a bundle and D5 costs nothing. But `BundleAsset` has no `exchange` field and
unknown fields are rejected, so a restore today silently drops every venue. That matters more
than it looks: the *documented recovery path* for this app is a bundle, so a venue that does
not survive one is not an identity however well it is stored. **Decided in D10:**
`BundleAsset` gains `exchange` and the format takes its `v2` bump with a `v1 -> v2`
upgrader.

## 13. Landing order

**Three slices, and the schema-risky one is last.** CF-B1, adopted 2026-12-02: the earlier
order put the only `DROP TABLE` first, where it bought nothing and could fail alone.

1. **Identity, read and write — this spec, first PR.** `assets.exchange`, the ISIN index,
   `asset_pricing_identity` (§4), the resolver behind an `IdentityResolver` seam, the
   `openfigi` adapter, `OPENFIGI_API_KEY` wiring, the write path that resolves on save,
   §5.4's call sites switched to the **resolved provider symbol** with the currency taken
   from the quote envelope (D7), and the bundle `v2` that carries the venue (D10). Additive
   DDL (§10): no drop, no backfill, no restore remap — the only non-additive thing in the
   slice is the bundle *format*, which is versioned rather than edited. Includes the
   repair script below, because resolutions are only written on save and every existing row
   predates the resolver.
2. **Import and review UI — this spec, second PR.** CSV `isin` and `exchange` columns,
   `ProposalAsset.exchange`, the listing picker for the ambiguous case (D3), the currency
   proposal, and the priceability verdict (§6). Depends on slice 1 for the resolver; touches
   no schema.
3. **The price-table split — its own specification.** `asset_prices` + `fx_rates`, the
   backfill with its `RAISE` guard, the restore remap, the CASCADE change, the
   `check_migrations.sh` pin rewrite, the `seed_price` signature change, and the deploy
   runbook with its real outage window (D4, §4, §10).

Why this order rather than size: each slice is independently useful and independently
revertible, and the slice that can lose data is the one shipped alone, last, with a
document that is about nothing else. The cost is one extra specification to write; the
alternative was a document whose schema section carried the whole rollback risk beside a
resolver that carries none.

**What slice 1 does not buy, stated plainly.** It removes a latent hazard (D1, §1's
ticker-reuse case) and makes the price path name the right instrument. It fixes **no user's
report**: the holding that motivated this work is delisted and its report already produces
(PR #101, §15). The business case for slice 1 is the wrong-issuer 200, not a 404 the user can
see. Anyone judging this by "does the bug go away" will find it already gone.

**Ordering inside slice 1:** schema → resolver + fake → write path → call sites → gate.
Each step keeps the tree green; the gate goes last because its job is to keep the call sites
switched, so it can only fail on code written before it.

### 13.1 The repair path, without which slice 1 only helps new rows

Resolution happens on write. Nothing in this design writes `symbol`, `isin` or `exchange`
after the fact, and the documented recovery path is a bundle — which reproduces the same
unresolved row. So a shipped slice 1 would leave every existing asset priced by its label
until somebody edits it, and an asset with no ISIN could not be repaired at all.

**`scripts/reresolve_pricing_identity.sh` (or its `cargo run --bin` equivalent)**, with these
properties:

- **Dry run by default.** It walks assets whose `isin` is set and which have no
  `asset_pricing_identity` row, resolves them in batches (§5.3), and prints a table:
  `symbol | isin | exchange | outcome | provider_symbol | currency`. Nothing is written.
- **`--apply` writes only what the dry run printed**, in one transaction, and only rows whose
  outcome is `Resolved`. `Ambiguous` rows are printed with their candidates and left alone —
  that is a human decision (D3), and a script that guesses is the thing this design removes.
- **Idempotent and re-runnable.** `ON CONFLICT (asset_id, provider) DO UPDATE` sets
  `resolved_at` and the symbol; a second run changes nothing.
- **It reports, loudly, how many it could not resolve** and why (`NoUniversalId`,
  `UnknownSymbol`, `RateLimited`), because a repair script that silently skips is the failure
  mode §7 exists to prevent.

Not in slice 1: a route or UI to edit identity (§12). The script is the operator's tool; the
route is a later slice with its own access-gate question.

## 14. Open decisions blocking implementation

These came out of round 1 of the Goldfish review (`goldfish_review_report.md`). They are
decisions, not defects, and each rewrites part of the document above.

| # | Decision | Why it blocks |
| --- | --- | --- |
| O1 | **Stage order.** **ANSWERED 2026-12-02, and adopted.** §13 is now three slices: identity read/write (additive DDL), import UI, then the price-table split as its own specification. The schema-risky work is last and isolated. The live-bug argument that originally drove this is spent — PR #101 fixed that report — so the case for slice 1 is §1's wrong-issuer 200, not a 404 (§15). | Resolved; §4 and §13 are rewritten around it. |
| O2 | **Trait scope.** **ANSWERED 2026-12-02: resolution only.** `IdentityResolver` with `resolve_many` and `provider()`; the price path keeps its socket seam (`src/test_provider.rs` + `check_pricing_seam.sh`), and `schemas::PriceSource` keeps its name (§5.1). | Resolved; §5.1 rewritten, §9's resolver-fake bullet narrowed to resolution. |
| O3 | **Is the price-table split in this spec at all?** **ANSWERED 2026-12-02: no.** It is its own specification (§13 slice 3), taking D4's full form with its own rollback and its own deploy runbook. The roadmap's smaller move — add `asset_id` in place, keep one table — is explicitly rejected in D4, not deferred to it. | Removed from §4 and §9; the split's spec inherits §4's two recorded consequences. |
| O4 | **Does `exchange` round-trip through the backup?** **ANSWERED 2026-12-02: yes, at a `v2`.** `BundleAsset` gains a nullable `exchange`, `v2.json` is generated, `ACCEPTED_VERSIONS` gains `v2` keeping `v1`, and `restore.rs` gains a `v1 -> v2` upgrader (D10). | Resolved; §9 owns the round-trip test, §13 slice 1 owns the bump. |
| O5 | **D1's identity is contradicted by existing constraints.** **ANSWERED 2026-12-02.** `WriteError::IsinExists` widens to `(isin, exchange)` with `IS NOT DISTINCT FROM`, and `uq_assets_portfolio_symbol` stays because the label should not collide (§3 D1). | Resolved; one query changes, no caller. |
| O6 | **Repair path for the existing row.** **ANSWERED 2026-12-02.** A one-shot `reresolve_pricing_identity.sh`: dry run by default, prints every outcome, `--apply` writes only `Resolved` rows in one transaction, idempotent, and reports what it could not resolve (§13.1). A route to edit identity stays deferred (§12). | Resolved; §13.1 owns the properties, §9 the test. |
| O7 | **Measure the positive case.** **ANSWERED 2026-12-02, and the honest answer has two halves.** *Negative, 2026-12-01:* `ES0143416115` is delisted — Xetra's last trading day 2023-02-17 — so no resolver can price it, every Yahoo suffix form 404s, and the fallback that would "succeed" returns a different company (§1). *Positive, 2026-12-02, measured:* `US0378331005` → OpenFIGI returns **303 listings** with `exchCode` `US` carrying ticker `AAPL`, and `AAPL` → Yahoo returns `200` with `currency: USD`, `exchangeName: NMS`, last close `351.45`. **The chain closes.** Two findings from that measurement are not comfortable: OpenFIGI's `/v3/mapping` response carries **no `micCode` field** (only `exchCode`), so the MIC→`exchCode` table is load-bearing and cannot be read off the mapping response; and Yahoo rate-limited this workspace's egress IP twice during the measurement (`Edge: Too Many Requests`), which is §5.3's per-IP limit observed rather than read. | The design is demonstrable for a live listing. What remains unmeasured: any *real user holding* that is failing today and still tradable — GTQ1 is not one (§15), and the operator has not supplied another. |
| O8 | **§7's empty cells** — what `Ambiguous`, `NoUniversalId` and `ProviderDown` return on the REST lookup route and the MCP tool. | Deleting the pick rule changes a documented route as a side effect. |
| O9 | **Resolution cache policy.** No TTL, no re-resolve trigger, nothing states whether an automated resolve may overwrite `source='human'`. `resolved_at` currently has no reader. | A wrong listing is permanent and legible but not fixable. |
| O10 | **§6's endpoint.** No route is named for the per-asset preview, no batch size, no mid-preview outage behaviour. | The section the operator's bug actually routes through. |
| O11 | **Who runs the migration.** The outage-window half is answered: `0007` is additive, so the old binary keeps serving and there is no window between migrate and roll (§10). What remains is staffing. | §10 states an ordering it does not staff. |
| O12 | **Is this one spec or three?** **ANSWERED 2026-12-02: three, with two here.** Slice 1 (identity read/write) and slice 2 (import UI) are this document's two PRs; slice 3 (the price-table split) is its own spec with its own rollback (§13). Risk profiles differ, so the splits differ. | Resolved; §13 is rewritten around it. |
| O13 | **What does the app do with a delisted security?** **ANSWERED 2026-12-01, and it is not what this spec builds.** The operator sold GTQ1 well before the 2023 delisting, so there is no open position to mark. The report fails anyway because a **closed** position is required to have a live price — see §15. | The reported defect has a different, much smaller cause. §15. |

## 15. What `No price for GTQ1` actually was

Traced 2026-12-01 after the operator confirmed the holding was sold long before the
delisting. It is not an identity failure, and no resolver in this document fixes it.

1. The buys and sells are in `transactions`. The asset row never goes away — position is
   derived from transactions, and `assets` has no closed or active flag.
2. The dated report iterates every asset with **any** transaction at or before the window
   end (`in_scope`, `analytics.rs:979`). Sold years ago still satisfies that.
3. It then demands a close at or before the window end (`analytics.rs:1013`, `resolve_close`
   at `:880`). The database read is a **narrow** window, `[to − FX_LOOKBACK_DAYS, to]`
   (`window_start` at `:886`, used at `:889` and `:899`), so a cached 2021 row does not
   satisfy it. The provider is asked, and Yahoo
   404s — the security is delisted (§1).
4. `NoData` → `missing.add_price("GTQ1")` (`:1055`) → the report refuses to produce a tax
   document, and the UI prints `No price for GTQ1`
   (`frontend/src/components/ReportControls.tsx:91`).
5. **The close is never used.** `replay_at` spends `current_price` only on `market_value`
   and `unrealized_gain_loss` of **open** lots (`tax_engine.rs:1021-1046`). Realized P&L comes
   from `replay()`, which takes no price parameter at all (`tax_engine.rs:670-819`). A flat
   position has no open lots, so the missing close
   contributes nothing to any figure on the report.
6. The undated paths have the same disease with a softer symptom: `analytics.rs:187-194`
   logs a WARN and substitutes zero, and `stats_engine.rs:199` does it again. Zero is the
   right value for a flat asset — but each portfolio open still pays a doomed provider call.
7. **The FX leg is not involved, and that is corroborating evidence.** The live row is
   `EUR` in a `EUR` portfolio, so `fx_applied` is false (`analytics.rs:972`) and the report
   never asks for a rate — which is why the failure named `missing_prices` and not
   `missing_rates`. The sale was 2022-02-04, a year before the delisting, and realized P&L
   comes from the transaction's own price and fee, so no figure in the report was ever
   silently wrong. The bug is a refusal to produce a correct document, not a wrong number.

**The defect: a closed position is required to have a live market price.** It is not free of
subtlety to decide "open": the answer must come from the engine, because a `SPLIT` is a ratio
multiplier applied to open lots (`tax_engine.rs:802-815`), so a signed sum of transaction
quantities is wrong.

**SHIPPED 2026-12-02, PR #101 (`0bb33d3`).** Recorded here because this document predicted the
wrong shape and a reader deserves the correction. The two candidate shapes were:

- **(a) reorder inside `replay_at`**, obtaining a close only if a lot remains open. This needs
  `resolve_close` reachable from the engine, which moves the API's provenance taxonomy
  (`CloseFailure`, `PriceSource`, the `missing_*` caps) into the engine layer.
- **(b) two-pass at the call site** — run `replay_at` with a zero price, inspect `open_lots`,
  fetch a real close only when non-empty. Costs a second engine run for every held asset.

What shipped is **neither, and cheaper than both**. `replay_at` builds its lots first and
returns early when none has quantity, so a flat position never fetches a valuation-date rate at
all — that half is (a) without moving `resolve_close`. The call site keeps its order and asks
the openness question **only when `resolve_close` has already failed with `NoData`**, reusing
that probe's result for the row and the totals — so a genuinely held asset runs `replay()`
exactly once, which (b) could not promise. The earlier claim that "(a) is the better shape: one
run, and the rule lives next to the lot logic" was right about the rule and wrong about the
cost: the failure-driven version gets one run *and* keeps the taxonomy where it belongs.

One consequence worth carrying into this document: a flat position reports **no** pricing
provenance, on the resolved-close path as well as the probe path. Otherwise a tax file's
contents would depend on whether a provider happened to answer.

**Consequence for this document.** The identity work no longer has a live defect attached to
it, and O7 can never be demonstrated with this holding — the closed-position fix (§15) is what
makes the reported failure go away, and it needs none of this design. What remains is the
operator's judgement, recorded here so the next reader does not re-litigate it: the coupling
this spec removes is **latent, not benign**. A provider symbol derived from a ticker string is
silently reassigned by the real world — `GAM` on Madrid moved from this ISIN to an unrelated
company (§1) — and nothing in the current schema would notice. The dangerous direction is not
a 404, it is a 200 for the wrong issuer. On that basis the work stands, and it should be
judged on §1's ticker-reuse case and §11's risks rather than on a bug it does not fix.
