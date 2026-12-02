# Pricing identity: an asset is an ISIN and a venue, not a ticker

- **Date:** 2026-12-01
- **Status:** Spec under Goldfish review, round 1 repairs applied. Not approved for
  implementation; §14 lists the decisions that block it.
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

**Open, and it contradicts D1 as written:** `services/assets.rs:80-91` refuses any asset
whose ISIN already exists in the portfolio (`WriteError::IsinExists` → 409), so two
listings of one fund cannot be stored today — which D1 requires. See §14.

### D2 — The provider symbol is derived, never stored on `assets`

No `assets.pricing_symbol` column. Provider coupling lives behind a `PriceSource` trait
and in a resolution table that is regenerable and deletable.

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

*Rejected: the roadmap's smaller move — add `asset_id` to `historical_prices` in place,
keep one table.* It delivers §5.4's `asset_id` reads without the FX split, the restore
remap or the CASCADE change, and it is the honest cheaper option. It is rejected only
because it leaves asset closes and FX pair rates in one table, which is a separate defect
with a separate risk profile — and that argument is open in §14.

**Implements:** §4 (3), (4), (5), (6).

### D5 — FX rates are not backed up

They are re-fetchable market data, and **this is already the behaviour**: `export.rs:180-212`
builds the exported symbol set from the portfolio's holdings (`symbols.insert(a.symbol.clone())`
at `:199`), so pair rows were never in a bundle. The split keeps it that way and makes it
explicit rather than incidental.

*Rejected: exporting `fx_rates` as market data.* It would be the one bundle section that
is global rather than owned, which is exactly the hazard `backup/mod.rs:73-75` names, and
it buys nothing a re-fetch does not.

**Implements:** §4 (4), §12.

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

*Rejected: an empty-schema-only migration, backfill as a separate operator script.* It is
smaller and it is defensible on a nukeable deployment; it is rejected because "the operator
will reimport" is a promise about the future written into a migration that runs at every
boot, on every database, including CI's.

**Implements:** §4, §8.

## 4. Target schema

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
    provider        TEXT   NOT NULL CHECK (provider IN ('yahoo', 'eodhd')),
    provider_symbol TEXT   NOT NULL,
    source          TEXT   NOT NULL
                    CHECK (source IN ('isin+venue', 'isin-unique', 'human')),
    currency        TEXT,               -- the quote envelope's currency, D7
    resolved_at     DATE   NOT NULL DEFAULT (now()::date),
    PRIMARY KEY (asset_id, provider)
);

-- (3) Asset closes, owned by the asset. Replaces historical_prices for holdings.
CREATE TABLE asset_prices (
    asset_id    BIGINT NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    date        DATE   NOT NULL,
    close_price TEXT   NOT NULL,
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

-- The pattern is the three-letter assumption, stated as a predicate rather than a
-- comment. fx_symbol (currency_service.rs:40-42) produces EURUSD=X — 8 characters —
-- and currency_service.rs:1807 asserts exactly that.
INSERT INTO fx_rates (currency_from, currency_to, date, close_price)
SELECT upper(substr(symbol, 1, 3)), upper(substr(symbol, 4, 3)), date, close_price
FROM historical_prices
WHERE upper(symbol) ~ '^[A-Z]{6}=X$'
ON CONFLICT DO NOTHING;

-- (6) Loud, not silent. A backfill that quietly drops rows is the failure this whole
-- document exists to remove, so the migration checks its own work before it drops the
-- table it read. 0006:38-61 is the precedent for a migration that raises rather than
-- rewrites what it does not recognise. §9 makes this the mutation the backfill test proves.
DO $$
DECLARE stranded bigint;
BEGIN
    SELECT count(*) INTO stranded
    FROM historical_prices hp
    WHERE upper(hp.symbol) ~ '^[A-Z]{6}=X$'
      AND NOT EXISTS (
          SELECT 1 FROM fx_rates f
          WHERE f.currency_from = upper(substr(hp.symbol, 1, 3))
            AND f.currency_to   = upper(substr(hp.symbol, 4, 3))
            AND f.date = hp.date);
    IF stranded > 0 THEN
        RAISE EXCEPTION 'fx_rates backfill left % pair row(s) behind', stranded;
    END IF;
END $$;

DROP TABLE historical_prices;
```

Notes the SQL cannot carry:

- **`ON DELETE CASCADE` is new, and it is opposed by a test that exists to forbid it.**
  `tests/foreign_keys_test.rs:100` is
  `the_schema_has_exactly_the_six_foreign_keys_and_none_of_them_cascades`, and its module
  doc says a cascade "would silently widen what they delete, which is worse". That test
  must be rewritten to name the two new cascading FKs and say why these two are allowed
  where the six are not — not deleted. Today a price row outlives its asset as an orphan
  keyed by a string; after this, deleting an asset deletes its history.
- **Cascade and delete-authorization do not obviously agree.** The delete route enumerates
  the transaction rows it is authorized to remove (`transactions.rs:382-391`). Rows the
  database removes by cascade cannot be enumerated or authorized. And `restore.rs:278`
  `DELETE FROM assets WHERE portfolio_id IN (…)` in replace mode would cascade away price
  history **even when `apply_prices` is false** — a new data-loss path. Both must be
  resolved before stage 1, not discovered during it.
- **The backfill fans out, and that is intended.** One `historical_prices.symbol` can join
  to several assets, and each gets its own copy of the series. That is D4's duplication
  cost, paid once at migration.
- **`historical_prices` is dropped, not kept as a view.** Nothing may read it after this
  change, and a compatibility view is a way for an old call site to keep compiling and be
  wrong.

## 5. The resolver

### 5.1 Shape — **not settled; see §14**

The intent is a per-provider seam for *resolution*, with provider naming behind it and
nowhere else. The shape below is the first sketch and it does not survive contact with the
call sites; §14 records the decision.

```rust
trait PriceSource {
    /// One listing, several candidates, or none. Never a guess.
    fn resolve(&self, isin: &str, mic: Option<&str>) -> Resolve;
    /// The close, or why there is none.
    fn price(&self, provider_symbol: &str, date: NaiveDate) -> Price;
}
```

What is wrong with it, stated so the decision is answerable:

- **The name is taken.** `schemas::PriceSource` already exists (`schemas.rs:351`, variants
  `Database`/`Provider`), is returned by `resolve_close` (`analytics.rs:866,868`) and is
  registered in the OpenAPI components. The file that needs both is `analytics.rs`.
- **No `async`, no `Result`, and neither `Resolve` nor `Price` is defined.** Every adapter
  is a network call, and the error type has to reach §7's taxonomy.
- **`price(symbol, date)` is single-date; the call sites are windows.** `analytics.rs:899`,
  `stats_engine.rs:139,154` and `get_rate`'s FX prefetch all fetch ranges, governed by
  `stored_window_is_fresh` / `PRICE_WINDOW_FRESH_DAYS` (`currency_service.rs:33`) and
  `FX_LOOKBACK_DAYS` (`:26`). None of that is expressible in the sketch.
- **No FX method, and `resolve` requires an ISIN.** A currency pair has neither. §5.4 puts
  `get_rate` behind this trait and §9 requires the fake to cover FX.
- **No corporate-actions method.** Split sync needs `events=splits`; `price` returns a
  close.
- **No write-back contract.** Every existing path is DB-first, then provider, then persists
  what it fetched (`cache_price`, the upsert near `currency_service.rs:904`). The sketch has
  no pool and no write contract, so nobody owns populating `asset_prices`.
- **Single ISIN, while §5.3 demands batching.** There is no `resolve_many`.
- **Adapter precedence is undefined.** The PK `(asset_id, provider)` permits rows for more
  than one provider and nothing says which wins.

Whether the trait covers pricing at all is the open question, not a detail: this repo has a
documented, tested, CI-enforced position *against* a trait mock for the price path —
`src/test_provider.rs` is a loopback stand-in injected through `base_url`, and its header
says a trait mock "would bypass URL building and response parsing, which is the code that
actually failed". The resolver genuinely has no seam (`lookup.rs:88` hardcodes the OpenFIGI
URL); the price path already has one.

Adapters, once settled, own provider naming and nothing else does — including
`fx_symbol`'s `EURUSD=X`, which is Yahoo syntax currently sitting in
`currency_service.rs:40` and is the reason an FX pair's provider form is in the database.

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

| Site | Today | After |
| --- | --- | --- |
| `analytics.rs:187` | current price by `asset.symbol` | resolved provider symbol |
| `analytics.rs:880`, `:899` (`resolve_close`) | window read and provider fetch by symbol | resolved provider symbol |
| `analytics.rs:1013` | the dated report's per-asset close, `resolve_close(…, &asset.symbol, …)` | resolved provider symbol |
| `analytics.rs:991` | **FX** prefetch: `fx_symbol(&asset.currency, &portfolio.base_currency)` | `fx_rates` by currency pair |
| `stats_engine.rs:139`, `:154`, `:195` | series and current price by symbol | `asset_prices` by `asset_id` |
| `currency_service.rs:535` (`get_rate`) | pair series by `fx_symbol` string | `fx_rates` by currency pair |
| `currency_service.rs:612`, `:621` (`get_price`) | provider call and cache read keyed by symbol | `asset_id` for the read, resolved symbol for the fetch |
| `currency_service.rs:767`, `:904` (`cache_price`, split insert) | **writes** keyed by symbol | keyed by `asset_id` |
| `currency_service.rs:1027` (split sync) | chart URL built from `asset.symbol` | resolved provider symbol |
| `backup/export.rs:331` (`prices_for`) | `SELECT … FROM historical_prices WHERE symbol = $1` | `asset_prices` by `asset_id`, emitted under the asset's label |
| `backup/restore.rs:394` | `INSERT INTO historical_prices (symbol, …)` | `asset_id` resolved from the bundle (see §11) |

Two things this table makes unavoidable. `get_price` and `get_historical_prices` need
**both** an `asset_id` (to read) and a provider symbol (to fetch), so their signatures
change in the schema stage, not the wiring stage — and `stats_engine`'s holdings arithmetic
is keyed `HashMap<String, Decimal>` end to end, which is a refactor, not a rename.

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

- `check_migrations.sh` pins the dropped table — `want historical_prices symbol|date|close_price`,
  the three `want_notnull` lines (`:366-371`) and `(symbol, date)` as an ON CONFLICT target
  (`:12`). Those are **removed**, `assets.exchange` and the three new tables are **added**,
  and the header's "all 55 columns of the eight tables" is corrected.
- `tests/foreign_keys_test.rs:100` asserts exactly six FKs and none cascading. It is
  rewritten to name the two new cascading FKs and say why these are allowed where the six
  are not — not deleted.
- The test half of the change is larger than the production half. `tests/common/mod.rs:551`
  `seed_price(symbol, …)` is the helper nearly every pricing test seeds through, and some
  callers seed symbols with **no asset row at all** (`pricing_outage_test`'s deliberately
  missing ticker). With `asset_id NOT NULL REFERENCES assets(id)` that is no longer
  expressible: **no asset, no price row** becomes a rule, `seed_price` gains an asset
  parameter, and every caller changes. Also `price_uniqueness_test.rs` (whose entire subject
  is the old PK), `fx_pricing_test.rs`, `analytics_test.rs`, `backup_test.rs` (including a
  `CREATE TRIGGER … ON historical_prices`), and the in-`src/` fixtures in
  `currency_service.rs`, `stats_engine.rs` and `tax_engine.rs`.

**New:**

- **`scripts/check_no_symbol_pricing.sh`** — with a literal predicate, not a description.
  It fails on a provider URL built from `asset.symbol` (the pattern is the `format!` at
  `currency_service.rs:1025-1028` and its siblings in `fetch_yahoo_price`), prints what it
  inspected, and fails rather than skips when it inspected nothing. Note that its second
  half — "reads `asset_prices` by symbol" — is vacuous after `0007`, because those tables
  have no `symbol` column and the compiler already refuses it.
- **A mutation test for that gate** (`tests/access_gate_test.rs` is the precedent) running
  the real script against a throwaway tree containing the one bad pattern, asserting the
  exact failing output.
- **A backfill test** for `0007`, applied the way `tests/migration_type_check_test.rs`
  does it — `include_str!` against a database at `0006`, because `test_db::test_pool` runs
  `sqlx::migrate!` and would apply `0007` before any test body could seed. Cases: an asset
  symbol matching **several** assets (fan-out duplication), a symbol matching **none**
  (dropped), a well-formed `EURUSD=X` row, a malformed pair row left behind on purpose, and
  the §4 (6) guard **raising** on it. That last case is the mutation that proves the guard;
  without it a wrong length predicate passes silently, which is exactly how this document
  shipped a `length(symbol) = 9`.
- **Hermetic resolver tests.** The resolver seam is what has no test path today —
  `lookup.rs:88` hardcodes the OpenFIGI URL and there is no injection point. A fake covers
  `Ambiguous`, `UnknownSymbol`, `ProviderDown` and `RateLimited` without a network. The
  *price* path already has its seam: `src/test_provider.rs`, injected through `base_url`
  and enforced by `check_pricing_seam.sh`. (An earlier draft of this section cited
  `docs/superpowers/reviews/2026-11-05-sell-pnl-breakdown.md` open item #1 as an unclosed
  gap in the FX path. It is wrong twice: the item is about fixtures being all USD-into-USD,
  and it was **Discharged 2026-11-09** by `tests/fx_pricing_test.rs`.)
- `check_pricing_seam.sh` does not watch the new adapters — it greps for
  `CurrencyService::new()` outside `main.rs`, so an adapter constructing its own client
  walks through a door the existing gate does not. Extend it to the new constructors.

## 10. Deployment

The rollout is disposable: drop the database, apply `0007` on an empty schema, reimport.
Who runs the migration, and by what, is not decided (§14).

Ordering still matters because the live deployment is `Recreate` with `replicas: 1`
(measured on titan 2026-11-15 and recorded in the **separate** `k8s-titan` repository —
`k8s-titan/apply/50-apps/portfolio-prism/`; nothing under this repo's own `k8s/` is
applied by anything, see `k8s/README.md`). Applying `0007` drops `historical_prices`, which
the **still-running old binary** reads on every price path, so there is an outage window
between the migration and the image roll. It is short under `Recreate`, and it is real; the
spec states it rather than discovering it.

Before any of it: `pg_dump`. CNPG does a base backup at 03:00 with WAL archiving
(`k8s-titan/apply/30-databases/postgres-backup.yaml`), so recovery to yesterday is already
available, but a dump is free and the mounted SQLite volume is the *pre-cutover* copy, not
a current one.

If `OPENFIGI_API_KEY` is wanted, adding it to the `portfolio-prism-secrets` Secret is a
deployment step in `k8s-titan`, not a code change — and §1's own evidence about
`EODHD_API_KEY` is why an env-read key that nobody sets is a dead branch, not a fallback.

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
- **`asset_prices` has no `owner_id`.** Ownership is now transitive:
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
unknown fields are rejected, so a restore today silently drops every venue — and §10's
rollout *is* a reimport. That is O4, not a deferral.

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
   pin. Last, because the gate's job after stage 3 is to *stay* green — it can only fail on
   code written before stage 3, so its value is regression, not discovery.

## 14. Open decisions blocking implementation

These came out of round 1 of the Goldfish review (`goldfish_review_report.md`). They are
decisions, not defects, and each rewrites part of the document above.

| # | Decision | Why it blocks |
| --- | --- | --- |
| O1 | **Stage order.** Stage 1 is the only schema-risky stage and delivers nothing; `GTQ1` starts pricing in stage 3, and stages 2–3 do not need the table split at all. A first slice of *resolver + resolved symbol into `historical_prices` as it stands* fixes the live bug with no `DROP TABLE`, no restore remap and no CASCADE change. | Determines whether §4 and §13 exist in this form at all. |
| O2 | **Trait scope.** Does the new seam cover pricing, or resolution only? The repo has a documented, CI-enforced position against a trait mock for the price path (§5.1). Resolution genuinely has no seam. Also: rename off `PriceSource`. | §5.1, §9, and which stage owns the write-back. |
| O3 | **Is the price-table split in this spec at all?** D4 is a different root problem (tenant-shared key) wearing this spec's clothes, and the roadmap's smaller move — add `asset_id` in place, keep one table — delivers §5.4's reads without the FX judgement, the restore remap or the CASCADE. | §4 (3)–(6), §9, §11. |
| O4 | **Does `exchange` round-trip through the backup?** Today it does not, and the rollout is a reimport. Fixing it is a bundle version bump with an upgrader. | §12, and whether venues survive the documented recovery path. |
| O5 | **D1's identity is contradicted by existing constraints.** `WriteError::IsinExists` refuses a second asset with a known ISIN in one portfolio, so two listings of one fund cannot be stored. Relax to `(isin, exchange)`? Does `uq_assets_portfolio_symbol` stay? | D1, §4, and whether the design can express its own model. |
| O6 | **Repair path for the existing row.** No route writes `symbol`, `isin` or `exchange`; resolution happens on write; the CSV has no ISIN column yet. Drop-and-reimport reproduces the broken row. | The motivating defect ships unfixed without this. |
| O7 | **Measure the positive case.** **ANSWERED 2026-12-01, and the answer is no.** `ES0143416115` (Siemens Gamesa) is delisted — Xetra last trading day 2023-02-17 — so no resolver can price it, and every Yahoo suffix form 404s. The design's success condition cannot be demonstrated with this holding, and the fallback that would "succeed" resolves to a different company. | The motivating defect is not an identity defect. See O13. |
| O8 | **§7's empty cells** — what `Ambiguous`, `NoUniversalId` and `ProviderDown` return on the REST lookup route and the MCP tool. | Deleting the pick rule changes a documented route as a side effect. |
| O9 | **Resolution cache policy.** No TTL, no re-resolve trigger, nothing states whether an automated resolve may overwrite `source='human'`. `resolved_at` currently has no reader. | A wrong listing is permanent and legible but not fixable. |
| O10 | **§6's endpoint.** No route is named for the per-asset preview, no batch size, no mid-preview outage behaviour. | The section the operator's bug actually routes through. |
| O11 | **Who runs the migration, and the outage window** between `0007` and the image roll. | §10 states an ordering it does not staff. |
| O12 | **Is this one spec or three?** O1 + O2 + O3 together suggest *resolver + identity*, *price-table ownership*, *import UI* are three changes with three risk profiles and three rollbacks. | Everything above. |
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
