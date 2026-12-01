# Pricing identity: an asset is an ISIN and a venue, not a ticker

Status: **approved design, awaiting spec review.** Written 2026-12-01, from a live
`No price for GTQ1` on titan. Supersedes the ordering in
`docs/roadmap/pricing-identity.md`, which this document both confirms and corrects: its
step 1 (a bad ticker must be legible) shipped as #92, and its steps 2–3 are what this
specified design replaces with a provider-neutral one.

Every claim marked *measured* was run on 2026-12-01 against the code at `a4af2e1`, the
live cluster's manifests, or the public providers. Claims that are inference say so.

## 1. Problem

`assets.symbol` is four things at once: the human's name for a holding, the identity
inside a portfolio (`uq_assets_portfolio_symbol`), the key into `historical_prices`, and
the query string sent to the pricing provider. For a US listing those coincide. For
anything else they do not, and the failure is quiet.

What that costs, on the live app:

- **The ticker cannot be resolved by any rule the app could write.** `GTQ1` is a Xetra
  listing. Yahoo answers `No data found, symbol may be delisted` for `GTQ1` **and for
  `GTQ1.DE`** — measured, both, against `/v8/finance/chart/`. So the suffix-suffixing
  "fix" that the shape of the bug invites does not exist: the suffixed form is not a
  wrong answer, it is no answer. Any table that guesses a provider symbol from a security
  symbol is guessing, and a wrong guess that returns a 200 is worse than a 404 because it
  prices a different listing.
- **The currency was guessed from the same string and stored.** `detect_currency`
  (`currency_service.rs:1097-1119`) is a suffix table — `.DE`/`.F`/`.FR`/`.MC` → EUR,
  `.L` → GBP, else **USD**. `GTQ1` matches nothing, so a EUR holding was written as USD.
  `services/assets.rs:94-98` only consults it when the create left the currency empty, so
  the guess is the default path, not the exception. A wrong currency is worse than a
  missing price: it produces a number.
- **The universal identifier is already collected and already ignored by pricing.**
  `resolve_isin` (`api_routes/lookup.rs:70`) maps an ISIN to a provider ticker through
  OpenFIGI with a Yahoo search fallback. It is wired to the lookup route and the agent's
  `lookup_asset` tool. `get_price` (`currency_service.rs:612`) takes a `symbol` and uses
  `isin` only for the EODHD branch — which is dead in this deployment, because it needs
  `EODHD_API_KEY` (`currency_service.rs:397`) and there is no `EODHD` anywhere in
  `k8s-titan/apply/` (measured by grep over the whole apply tree; not confirmed on the
  pod's environment).
- **One ISIN is not one listing.** `US0378331005` returns **303** records from OpenFIGI
  (`AAPL/US`, `AAPL/UA`, `AAPL/UC`, …) — measured. The current pick rule is
  `lookup.rs:117-120`: prefer `exchCode == "LX"` for LU ISINs, otherwise take the first.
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
reader will reach for.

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

### D2 — The provider symbol is derived, never stored on `assets`

No `assets.pricing_symbol` column. Provider coupling lives behind a `PriceSource` trait
and in a resolution table that is regenerable and deletable.

*Rejected: `assets.pricing_symbol` (nullable, provider-facing), the roadmap's step 3.*
It works, and it puts a provider's naming scheme into the identity table, which means the
second provider is a schema conversation and the first provider's deprecation is a data
migration. The operator rejected this specifically.

### D3 — Venue from the statement; a human picks when it does not disambiguate

`assets.exchange` is filled from the broker statement when the statement carries a venue.
When it is absent, or when `isin + mic` still does not narrow to one listing, the resolver
returns `Ambiguous(candidates)` and the import review asks a human to choose once. The
choice is stored with `source = 'human'`.

*Rejected: a better heuristic.* `lookup.rs:117-120` is deleted, not improved. "Prefer the
Luxembourg exchange for LU ISINs" is a guess about a fund's domicile dressed as a rule
about where it trades, and the fallback is `records.first()`.

### D4 — Price series belong to the asset; FX is separated out

`historical_prices` splits into `asset_prices` (per `asset_id`, tenant-owned) and
`fx_rates` (currency pair, global market data). See §4.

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

### D5 — FX rates are not backed up

They are re-fetchable market data, and **this is already the behaviour**: `export.rs:180-212`
builds the exported symbol set from the portfolio's holdings (`symbols.insert(a.symbol.clone())`
at `:199`), so pair rows were never in a bundle. The split keeps it that way and makes it
explicit rather than incidental.

### D6 — Resolutions are cached in their own table, with provenance

`asset_pricing_identity` records what was resolved, for which provider, and **why**
(`source`). Without provenance, a wrong listing is indistinguishable from a right one
three months later.

### D7 — Currency comes from the resolved quote

The quote that produced the price carries a currency; that is the proposal the review UI
shows. `detect_currency` is demoted to a last resort when no provider answer exists, and
it is never silently stored — the same rule as D3: a guess is a proposal, not a value.

### D8 — The import carries `isin` and `exchange`

The browser CSV importer maps exactly `['date','symbol','type','quantity','price','fee']`
(`CsvImportModal.tsx:235`) — it has **no ISIN column at all**. Both become mappable
columns. `ProposalAsset` gains `exchange` as `#[serde(default)]`, so every payload that
does not send it stays valid — the ordering that lets a wire change land before any
client depends on it.

### D9 — Migration `0007`, with a backfill, even though the deployment is nukable

The operator can drop the database and reimport, which removes the audit-before-applying
ceremony the roadmap demanded. It does not remove:

- `sqlx::migrate!` running at startup, so a migration that raises is a crashloop;
- per-migration checksums, which make `0001_init.sql` immutable — editing it would pass a
  nuke-and-rebuild and break every database that already applied it, including CI's
  service database and the one `cargo test` creates per test (`src/test_db.rs`);
- the `.sqlx/` prepare cache (§8), which the image builds from with no database in reach.

So `0007` carries a best-effort backfill. Nukable is a convenience, not a licence for a
migration that only works on empty data.

## 4. Target schema

```sql
-- (1) The venue. Nullable: a statement may not carry one, and an asset with no ISIN has
-- nothing to resolve from anyway. ISO 10383 MIC, stored uppercase.
ALTER TABLE assets ADD COLUMN exchange TEXT NULL;

-- (2) Derived, regenerable, deletable. NOT identity: deleting rows costs lookups, not data.
CREATE TABLE asset_pricing_identity (
    asset_id        INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    provider        TEXT    NOT NULL,   -- 'yahoo' | 'eodhd' | ...
    provider_symbol TEXT    NOT NULL,
    source          TEXT    NOT NULL,   -- 'isin+venue' | 'isin-unique' | 'human'
    resolved_at     DATE    NOT NULL,
    PRIMARY KEY (asset_id, provider)
);

-- (3) Asset closes, owned by the asset. Replaces historical_prices for holdings.
CREATE TABLE asset_prices (
    asset_id    INTEGER NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    date        DATE    NOT NULL,
    close_price TEXT    NOT NULL,
    PRIMARY KEY (asset_id, date)
);

-- (4) FX pair rates: market data, no asset, no owner. The provider's pair form
-- ('EURUSD=X') never appears here; the pair is spelled in currency codes.
CREATE TABLE fx_rates (
    currency_from TEXT NOT NULL,   -- ISO 4217, uppercase
    currency_to   TEXT NOT NULL,
    date          DATE NOT NULL,
    close_price   TEXT NOT NULL,
    PRIMARY KEY (currency_from, currency_to, date)
);

-- (5) Backfill, best-effort. A database that is dropped and reimported needs none of
-- this; one that is not must not silently lose its cached history.
INSERT INTO asset_prices (asset_id, date, close_price)
SELECT a.id, hp.date, hp.close_price
FROM historical_prices hp
JOIN assets a ON upper(a.symbol) = upper(hp.symbol)
ON CONFLICT DO NOTHING;

INSERT INTO fx_rates (currency_from, currency_to, date, close_price)
SELECT upper(substr(symbol, 1, 3)), upper(substr(symbol, 4, 3)), date, close_price
FROM historical_prices
WHERE symbol LIKE '%=X' AND length(symbol) = 9
ON CONFLICT DO NOTHING;

DROP TABLE historical_prices;
```

Notes the SQL cannot carry:

- **`ON DELETE CASCADE` is new and it is a behaviour change.** Today a price row outlives
  its asset as an orphan keyed by a string. After this, deleting an asset deletes its
  history. `asset_delete_test.rs` is the place that has to say so out loud — the delete
  route already enumerates the transaction rows it is authorized to remove, and price
  rows now belong on that list.
- **The FX backfill assumes three-letter codes**, which every pair the app has ever built
  satisfies (`fx_symbol` uppercases two ISO 4217 codes and appends `=X`). Anything else
  is left behind rather than guessed at, and the `WHERE` is what makes that explicit.
- **`historical_prices` is dropped, not kept as a view.** Nothing may read it after this
  change, and a compatibility view is a way for an old call site to keep compiling and be
  wrong.

## 5. The resolver

### 5.1 Shape

```rust
trait PriceSource {
    /// One listing, several candidates, or none. Never a guess.
    fn resolve(&self, isin: &str, mic: Option<&str>) -> Resolve;
    /// The close, or why there is none.
    fn price(&self, provider_symbol: &str, date: NaiveDate) -> Price;
}
```

Adapters: `openfigi`, `yahoo`, `eodhd`. Provider naming lives here and nowhere else —
including `fx_symbol`'s `EURUSD=X`, which is Yahoo syntax currently sitting in
`currency_service.rs:40` and is the reason an FX pair's provider form is in the database.

### 5.2 The venue mapping is a standard, not a guess

MIC `XETR` → Yahoo suffix `.DE` → OpenFIGI `exchCode` `DE` is a published cross-reference
(ISO 10383 ↔ provider exchange codes), finite and testable. This is the line between this
design and `detect_currency`: `detect_currency` infers a venue from a *security symbol*,
which contains no such information; the adapter maps a *venue the human stated* between
two vocabularies for it. The mapping table is checked in — a few dozen rows covering the
venues this deployment's statements can produce, unit-tested, no network at request time —
and regenerated from OpenFIGI's exchange list rather than hand-edited.

### 5.3 Batching, because a reimport must survive the rate limit

Measured limits, per 60-second window, per key or per IP without one
([openfigi.com/api/documentation](https://www.openfigi.com/api/documentation),
[overview](https://www.openfigi.com/api/overview)):

| | no key | free key |
| --- | --- | --- |
| `/mapping` requests | 25/min | 250/min |
| jobs per `/mapping` request | 10 | 100 |
| `/search`, `/filter` | 5/min | 20/min |

No daily cap is published. `openfigi_lookup` today posts **one job per request**
(`lookup.rs:87`), so a 300-asset reimport is 300 requests — twelve minutes at the
anonymous limit, and a 429 well before that if anything else is asking. Two changes:

- batch ISINs, 10 per request without a key and 100 with one;
- read `OPENFIGI_API_KEY` from the environment, mirroring how `EODHD_API_KEY` is read at
  `currency_service.rs:397`, and stay anonymous when it is unset.

Yahoo's search-by-ISIN fallback stays one-per-request; it is a fallback, and the measured
behaviour (`US0378331005` → one quote) is that it answers.

### 5.4 What stops using `symbol`

| Site | Today | After |
| --- | --- | --- |
| `analytics.rs:187` | current price by `asset.symbol` | resolved provider symbol |
| `analytics.rs:871`, `:969` | window fetch by symbol | resolved provider symbol |
| `stats_engine.rs:139`, `:154`, `:195` | series and current price by symbol | `asset_prices` by `asset_id` |
| `currency_service.rs:535` (`get_rate`) | pair series by `fx_symbol` string | `fx_rates` by currency pair |
| `currency_service.rs:1027` (split sync) | chart URL built from `asset.symbol` | resolved provider symbol |

Split sync is the third site with this disease and the one most likely to be missed: it
silently finds no splits for any asset whose broker ticker Yahoo does not know, and #95
means it currently reports that as "all caught up".

**No route writes `symbol`.** `PATCH /api/portfolios/<pid>/assets/<aid>` updates `currency`
and nothing else (`AssetUpdate` is one field, `schemas.rs:129-131`; the write is
`transactions.rs:80`). That is not an omission to fix here: with prices keyed by
`asset_id` a rename can no longer detach history, but a rename would still invalidate a
resolution and a human's listing choice for no benefit. Adding a symbol-editing route is
a separate decision with this document as its prerequisite.

## 6. Import path and the review UI

Per asset, the preview shows:

- the **resolved provider symbol** and the rule that produced it (`ISIN + venue`,
  `ISIN unique`, or `human choice`) — a resolution the user cannot see is a guess with
  extra steps;
- a **listing picker** when the resolver returns `Ambiguous`;
- the **currency from the resolved quote**, editable, replacing `detect_currency`'s
  silent default;
- a **priceability verdict** from one provider call, naming the symbol it tried.

The CSV importer gains `isin` and `exchange` as mappable columns. An asset with neither
an ISIN nor a resolvable ticker is not silently created: it is `NoUniversalId`, and the
import says so before anything is written.

## 7. Failure taxonomy

`#92`'s split — `NoData` ("we asked, there is nothing") versus `ProviderUnavailable` ("we
could not ask") — is the foundation. On top of it:

| Outcome | Meaning | Shown as |
| --- | --- | --- |
| `Resolved` | one listing, priced | normal |
| `Ambiguous(candidates)` | ISIN (+venue) left a choice | picker at import; refusal later |
| `NoUniversalId` | no ISIN, nothing to resolve | refusal at import, naming the asset |
| `UnknownSymbol` | provider has never heard of it | 422 naming the symbol tried |
| `ProviderDown` | could not ask | 503, retryable |

`UnknownSymbol` must never be reported as `ProviderDown` — that is the inversion #92
removed, and the pre-flight check is only honest because that distinction exists.

## 8. `.sqlx` prepare cache

The schema change invalidates every cached query touching the renamed tables. `cargo sqlx
prepare --check` is a CI gate and `check_sqlx_cache.sh` refuses to skip when its tool is
missing, so the regenerated `.sqlx/` must land **in the same commit** as the migration:
`scripts/dev-db.sh` for the database, `sqlx migrate run`, `cargo sqlx prepare -- --all-targets`.
The Dockerfile builds with `SQLX_OFFLINE=true` from that cache, so a stale cache ships a
binary compiled against a schema that no longer exists.

## 9. Verification gates

All eleven backend gates from `AGENTS.md`, in CI's order, plus:

- **`scripts/check_no_symbol_pricing.sh`** — fails if `src/` builds a provider URL from
  `asset.symbol` or reads `asset_prices`/`fx_rates` by symbol. Same shape as
  `check_pricing_seam.sh` and `check_access_gate.sh`: print what it inspected, fail rather
  than skip when it inspected nothing.
- **A mutation test for that gate** (`tests/access_gate_test.rs` is the precedent) running
  the real script against a throwaway tree containing one bad citation. A gate nobody can
  prove fails is a grep.
- **`check_migrations.sh`** gains a pin for the new tables, the way it pins the exact
  `upper(symbol)` expression for `0006`.
- **Hermetic resolver tests.** The `PriceSource` trait is the seam the review record for
  the sell-P&L work said was missing (`docs/superpowers/reviews/2026-11-05-sell-pnl-breakdown.md`,
  open item #1: the FX path had no test because `CurrencyService` had no seam). A fake
  `PriceSource` covers `Ambiguous`, `UnknownSymbol`, `ProviderDown`, and the FX path
  without a network.
- **A test that `0007`'s backfill is correct** on a database seeded with both asset rows
  and `=X` pair rows under the old schema — the one part of the migration that is a
  judgement rather than a rename.

## 10. Deployment

The rollout is disposable: drop the database, apply `0007` on an empty schema, reimport.
Ordering still matters because the deployment is `Recreate` with `replicas: 1`
(measured on titan 2026-11-15 and recorded in `k8s-titan`): the image rolls last, after
the schema, or the pod that comes up first is the one that fails.

Before any of it: `pg_dump`. CNPG does a base backup at 03:00 with WAL archiving
(`k8s-titan apply/30-databases/postgres-backup.yaml`), so recovery to yesterday is
already available, but a dump is free and the mounted SQLite volume is the *pre-cutover*
copy, not a current one.

## 11. Risks

- **Both resolvers down.** Nothing new can be resolved. Mitigated by the cache being
  persistent (a resolution made once survives a restart) and by `source='human'` remaining
  available as a manual path.
- **The MIC table goes stale or is wrong for a venue.** A wrong mapping produces
  `UnknownSymbol`, which is loud, not a wrong price. The dangerous direction — a mapping
  that resolves to a *different real listing* — is caught by the review UI showing the
  resolved symbol before anything is written.
- **Row growth.** Per-asset price rows duplicate a shared symbol across assets and
  owners. Bounded by holdings × history; at this scale it is noise, and it is the price
  of D4.
- **Restore maps bundle symbols to `asset_id`.** `uq_assets_portfolio_symbol` (`0006`)
  makes a symbol unique within a portfolio, and a restore is per-portfolio, so the
  mapping is unambiguous — but the code must say so rather than assume it.
- **`ON DELETE CASCADE` deletes history with the asset.** New, intended, and it belongs in
  the delete route's authorization message, not in a container log.

## 12. Explicitly deferred

| | why |
| --- | --- |
| `external_ref` on `transactions` | `docs/roadmap/external-fill-id.md`; different defect |
| `asset_type` `CHECK` | needs `SELECT DISTINCT asset_type` across live databases first |
| #95 split-sync outage reporting | same file, separate branch |
| A route to edit `symbol` | §5.4; needs this shipped first |
| Per-user pricing quotas | #35 |
| Changing the bundle's `prices` section | The backup format is a persisted artifact whose version register is `docs/backup-schema/README.md` (see "Versioning" in `2026-11-13-backup-export-restore-design.md`). The `prices` section keeps its shape and maps to `asset_id` at restore, so no new bundle version is needed for this change. |

## 13. Landing order

The stages are ordered by what unblocks what, not by size. Each is reviewable alone.

1. **Schema.** `0007`, the backfill, the regenerated `.sqlx/`, and the read/write sites
   moved to `asset_prices` and `fx_rates`. Behaviour-neutral: the same provider symbols
   are queried, by a different key. This is the only stage that touches the live schema.
2. **The resolver and adapters.** `PriceSource`, the three adapters, batching,
   `OPENFIGI_API_KEY`, the MIC table, and the fake every later test uses.
   Nothing calls it yet.
3. **Wiring.** `asset_pricing_identity` populated on write; §5.4's call sites switched to
   the resolved symbol; split sync included. This is where `GTQ1` starts pricing.
4. **Import and review UI.** CSV columns, `ProposalAsset.exchange`, the listing picker,
   the currency proposal, the priceability verdict.
5. **Gates.** `check_no_symbol_pricing.sh` and its mutation test, the `check_migrations.sh`
   pin. Last, because it must fail on the code as it stands between stages 3 and 5.
