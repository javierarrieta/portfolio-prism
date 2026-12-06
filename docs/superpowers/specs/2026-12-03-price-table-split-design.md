# The price tables: an asset's closes belong to the asset

- **Date:** 2026-12-03
- **Status:** **Implemented on this branch, and reviewed 2026-12-06.** The plan exists
  (`2026-12-03-price-table-split.md`) and Tasks 1–6 of it landed in `d8c254b..dc42efc`: `0008`
  creates and backfills `asset_prices` and `fx_rates`, the price layer and its call sites move to
  the asset key, the bundle keeps its label-keyed shape, and `0009` drops `historical_prices`.
  The review is `review_report_price-table-split.md` at the repo root; where it changed this
  document, the decision text now says what was built and why.
- **Predecessors:** `2026-12-01-pricing-identity-design.md` decided this split (D4) and carved it
  out (its §13 slice 3) because it carries the only `DROP TABLE` in the body of work. Slices 1a
  and 1b shipped; this is the third and last.
- **Review record:** `review_report_price-table-split.md` at the repo root — one reviewer reading
  the spec against the shipped code, which is what the two sibling records at this root
  (`goldfish_review_report.md`, `goldfish_review_report_closed-position.md`) could not do. It is not
  a goldfish round and does not claim to be one.

Claims marked *measured* were run against the code at `951a0c7` (the tip of the identity work).

## 1. Problem

`historical_prices` is one table holding two different things: an **asset's** closes and a
**currency pair's** rates. It has no owner (`migrations/0001_init.sql` gives it
`PRIMARY KEY (symbol, date)` and nothing else), so:

1. **Writing a price row is one tenant writing market data another tenant reads.** `backup/mod.rs`
   says so in as many words, and `allow_price_restore` exists because of it: a restore is not
   allowed to write prices unless an operator opts in.
2. **An asset's cached history is keyed by a provider's spelling of a symbol**, not by the asset.
   Slice 1b made this visible: after a resolution, an asset is *fetched* by its resolved symbol
   while the table still holds rows under the label, so **one instrument accumulates two
   histories** and nothing joins them. Every report after a resolution adds to the second one.
3. **Renaming an asset silently detaches its history.** Not fixed by this spec in the sense that
   nobody renames today (no route writes `symbol`), but the hazard is structural: the key is a
   string a human could change, not a row that cannot.

*Measured:* 9 write sites (`stats_engine` ×2, `tax_engine` ×1, `restore.rs` ×1,
`currency_service` ×5) and 4 read sites (`backup/export.rs`, `currency_service` ×3).

## 2. Goals and non-goals

**Goals.**

- **G1.** An asset's closes are owned by the asset: deleting the asset deletes them, and no
  tenant can write another tenant's.
- **G2.** One instrument has one history. Two spellings of the same symbol stop producing two
  sets of rows.
- **G3.** Currency-pair rates remain general market data, not a holding — and are not backed up.
- **G4.** The bundle format does not change. `v2.json` stays; no upgrader is owed.
- **G5.** No figure changes for an asset whose prices are already stored, beyond the truncation
  `close_price TEXT` already implies.

**Non-goals.**

- Renaming an asset (no route writes `symbol`; §12).
- The `stats_engine` defect where a delisted position that is still **open** is valued at zero.
  Its own roadmap entry owns it.
- The pair-prefetch over-refusal (identity spec §10.2), which refuses reports it could serve.
- An `(isin, exchange)` unique index (needs `NULLS NOT DISTINCT`; identity spec D1).

## 3. Decisions

### D1 — Two tables, and the FX half is not optional

`asset_prices(asset_id, date, close_price)` and `fx_rates(currency_from, currency_to, date,
close_price)`. See §4.

*Rejected: adding `asset_id` to `historical_prices` and keeping one table.* Cheaper — no restore
remap, no CASCADE change — but it leaves asset closes and FX rates under one key with **two ways
to identify a row**, so every query has to know which kind it is reading, forever, and the
`symbol` column stays as a key that means nothing for half the rows.

*Rejected: splitting asset closes only, leaving FX in `historical_prices`.* Half the work and the
`currency_service` pair path untouched. Costs a table named for something it no longer holds, and
every future reader learning that `historical_prices` now means "FX only". This was re-opened in
brainstorm and rejected on that ground: the name is the interface.

### D2 — Two files, one startup, and the rollback is a nuke

`0008` creates both tables, backfills and guards; `0009` drops `historical_prices`. Two files,
because every commit between the schema change and the last call site has to stay green, and one
file that did both would force them into a single commit.

**This is a change from what this decision first said**, which was one file "because
`sqlx::migrate!` runs at startup and a partial state cannot be resumed". That reason is wrong, and
the thing that makes it wrong is the thing that makes two files safe: `sqlx::migrate!` runs the whole
directory in one startup, so the deploy still sees one irreversible step — which is what `0009`'s
own header says and what the rollback below assumes. Splitting the file bought per-commit greenness
and cost nothing at deploy time. What the decision always meant — no expand-then-contract window, no
rollback that reads a table which stopped being updated — is unchanged.

**The rollback is: drop the database, deploy, reimport the last bundle.** No down-migration, no
restore remap of old data. The operator confirmed the deployment is nukable and the dataset is one
person's book, which is what makes that acceptable.

*Rejected: expand then contract, two migrations and two deploys.* It buys an observation window —
the old table still exists between the deploys — at the cost of a window in which the two tables
diverge and a rollback in the middle reads a table that stopped being updated. With a nukable
deployment the window buys little.

**The backfill stays anyway.** A migration runs on every database, not only the nuked one: a dev
database, CI's service database and each test database (`src/test_db.rs`) are non-empty by the
time later migrations apply. `0008` must therefore be correct on populated data, and its guard is
what proves it.

### D3 — Provider spelling wins; a genuine disagreement refuses the migration

For one asset and one date, the backfill may find rows under two spellings: the label
(`SWDA`) and the resolved provider symbol (`SWDA.DE`). The provider spelling is the more
trustworthy instrument identity — it is what the resolver chose and what every new write uses —
so it wins. When both exist **and the values differ as numbers**, the migration `RAISE`s naming
the asset, the date and both values.

**"Differ" is numeric, not textual.** `close_price` is `TEXT` and nothing normalised it on the way
in, so `100`, `100.0` and `100.00` are three texts for one price. A formatting difference is not a
disagreement about what the close was, and stopping a deploy over one is not worth a crashloop — so
each group is compared as a number, and the text that survives is the provider spelling's, which is
what a fresh fetch would have written. The exception is a close that will not parse as a number at
all: it cannot be compared to anything, and a migration that guesses when it cannot compare is the
one this file exists to refuse, so a group containing one falls back to textual comparison.

*Rejected: the label wins.* It preserves the exact figures the reports were reading, but discards
the row the resolver's spelling produced, and the "continuity" ends at the first refetch, which
writes under the other spelling anyway.

*Rejected: refuse every row with any sibling under another spelling.* Safest by doctrine, but on a
real book almost every resolved asset has both, so it would refuse nearly everything and force a
reimport every time. Identical values merge silently because there is nothing to decide.

### D4 — FX is still global, and that is deliberate

`fx_rates` has no owner. Writing it is still one tenant writing market data another reads, and
`check_access_gate.sh` still cannot see it (it inspects `src/api_routes` only). Accepted: a pair
is not a holding, and the alternative — a rate table per portfolio — duplicates market data by
portfolio for no isolation benefit that matters.

**The isolation improvement in this spec is for asset closes only.** Say so rather than implying
the whole table became safe.

### D5 — Two functions, not one with an enum

`get_historical_prices(asset_id, symbol, …)` serves assets; `get_historical_rates(from, to, …)`
serves pairs. See §6.

*Rejected: one function taking an enum of "asset or pair".* Every caller would state which kind it
means at the call site anyway, and an asset id in a pair position becomes a runtime bug rather
than a compile error.

## 4. Schema

```sql
-- Asset closes, owned by the asset. Deleting the asset deletes its history: a close for an
-- asset that no longer exists is not a record of anything, and the alternative (NO ACTION)
-- would make an asset delete fail until the cache was cleared by hand.
CREATE TABLE asset_prices (
    asset_id    BIGINT NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    date        DATE   NOT NULL,
    close_price TEXT   NOT NULL,
    PRIMARY KEY (asset_id, date)
);

-- Pair rates: market data with no asset and no owner. The provider's pair spelling
-- ('EURUSD=X') never appears here; the pair is spelled in currency codes.
CREATE TABLE fx_rates (
    currency_from TEXT NOT NULL,   -- ISO 4217, uppercase
    currency_to   TEXT NOT NULL,
    date          DATE NOT NULL,
    close_price   TEXT NOT NULL,
    PRIMARY KEY (currency_from, currency_to, date)
);
```

`close_price` stays `TEXT`, matching `historical_prices`. Changing it to `NUMERIC` is a separate
decision that would touch every reader and every assertion, and it is not this spec's.

**Two schema facts with consequences:**

- `asset_prices` is the **second cascading FK** in the schema (`asset_pricing_identity` is the
  first). `foreign_keys_test.rs` currently asserts seven FKs and exactly one cascade; it becomes
  eight and two, and its doc comment explaining why a cascade is allowed at all gains a second
  paragraph rather than a changed line.
- Both primary keys are `ON CONFLICT` targets. `asset_prices` takes over from
  `historical_prices`' `(symbol, date)`; `fx_rates` introduces a new one.

## 5. Backfill and guard

Order inside `0008`: create → backfill FX → backfill asset closes → the two guards. The drop is
`0009`, in the same startup (D2).

**Asset closes.** An asset's accepted spellings are `upper(a.symbol)` and, when it has one,
`a.exchange`-independent `asset_pricing_identity.provider_symbol`. Per `(asset, date)`:

| Rows found | Action |
| --- | --- |
| provider spelling only | copy |
| label only | copy |
| both, same value | copy once |
| both, same number in different text | copy once, keeping the provider spelling's text |
| both, different numbers | `RAISE`, naming asset, date and both values (D3) |
| either value will not parse as a number | compared as text, and any difference `RAISE`s (D3) |
| neither, and no asset claims that symbol | orphan: counted, reported, dropped |

Orphans are **not** an error. A deleted asset's prices are legitimately orphaned, and raising on
them would block every database where anything was ever deleted. They are counted and printed —
by `scripts/audit_price_keys.sh`, not by the migration, which runs unattended and stays silent.
The audit is where a human reads the number.

**FX.** Rows whose symbol matches `^[A-Z]{6}=X$` become `(from, to, date, close)`. That predicate
is the shape `currency_service::pair_from_symbol` parses, reimplemented in SQL — the migration
cannot call the Rust function, so there are two implementations of one rule and they agree today
(`an_fx_shaped_symbol_becomes_a_pair_row_in_currency_codes` pins the SQL half). One that matches
nothing is not an error. A pair row that matches the pattern but whose codes are not valid ISO 4217
is copied anyway — validating currency codes is not a migration's job, and the reader treats
unknown codes as unknown.

**FX refuses too, on the same numeric rule.** Two spellings of one pair — `EURUSD=X` and
`eurusd=x` fold to one key — carrying different numbers `RAISE`s, exactly as an asset's two
spellings do. This was not written down when the behaviour was first built; it is here now because a
reader of §5 alone would otherwise finish the section not knowing a pair can stop the migration
(`case_variants_of_one_pair_that_disagree_refuse_the_migration` is the test).

**Guard, before the drop.** Two counts, two `RAISE`s:

1. an FX-shaped row with no `fx_rates` counterpart;
2. a row that some asset claims but which produced no `asset_prices` row.

Both name what stranded. This is `0006:38-61`'s precedent — a migration that raises rather than
rewriting what it does not understand — and it is what makes the backfill verifiable on a
population this spec's author cannot see.

**Pre-deploy audit.** `scripts/audit_price_keys.sh`, following `scripts/audit_asset_symbols.sh`:
report, without changing anything, the rows where the two spellings disagree, the orphans, and the
FX-shaped count with any that fail to parse. A migration that raises is a crashloop with its
reason in a container log; an audit is the same information as a table you can read first.

## 6. Read and write path

A price row is identified by an asset, not a string, so the price layer takes an `asset_id` where
it caches:

```rust
pub async fn get_price(asset_id: i64, symbol: &str, isin: Option<&str>, pool: &DbPool) -> Result<Decimal>
pub async fn get_historical_prices(asset_id: i64, symbol: &str, start: NaiveDate, end: NaiveDate, pool: &DbPool)
    -> Result<Vec<(NaiveDate, Decimal)>, PricingError>
pub async fn get_historical_rates(from: &str, to: &str, start: NaiveDate, end: NaiveDate, pool: &DbPool)
    -> Result<Vec<(NaiveDate, Decimal)>, PricingError>
async fn price_from_db(asset_id: i64, date: NaiveDate, pool: &DbPool) -> Result<Option<Decimal>>
async fn prices_from_db(asset_id: i64, start: NaiveDate, end: NaiveDate, pool: &DbPool) -> Result<Vec<(NaiveDate, Decimal)>>
async fn cache_price(asset_id: i64, symbol: &str, date: NaiveDate, price: Decimal, pool: &DbPool)
```

**`symbol` stays alongside `asset_id`**, because it is what the *provider* is asked for. That is
slice 1b's separation and this spec does not undo it: the cache writes by asset, the fetch goes
out by symbol.

**`get_rate(from, to, date)` keeps its signature and contract** — DB first, provider second,
`stored_window_is_fresh` deciding — so `tax_engine`'s three calls and `stats_engine`'s rate cache
do not move. `rate_from_db` reads `fx_rates` by the pair.

**`fx_symbol(from, to)` stops being a database key** and becomes purely the provider's spelling,
used to build a URL. Same demotion 1b performed on asset symbols: a provider dialect belongs at
the edge that talks to the provider.

**Call sites that change:** three in `api_routes/analytics.rs` (including `resolve_close`, which
gains `asset_id`), four in `stats_engine.rs`, and `currency_service` internals. **The test half is
larger than the production half:** `tests/common/mod.rs`'s `seed_price(symbol, …)` is the helper
nearly every pricing test seeds through, and some callers seed a symbol with **no asset row at
all** — `pricing_outage_test`'s deliberately missing ticker. With `asset_id NOT NULL REFERENCES
assets(id)`, **no asset, no price row** becomes a rule, so `seed_price` takes an asset and every
caller changes.

**That test's intent must survive the change.** `pricing_outage_test` seeds a symbol the provider
does not know, to prove an unpriceable asset is not reported as an outage. It becomes an *asset*
whose symbol the provider does not know — not a deleted test and not a test that seeds an asset
only to have the fixture's point disappear.

## 7. Export and restore

**The bundle format does not change.** `prices[]` stays `{ symbol, date, close_price }`,
label-keyed, no `asset_id`, so `v2.json` does not move and no upgrader is owed (G4). Keeping the
label as the bundle's key is what makes this a table change rather than a format change.

**Export** reads `asset_prices` joined to `assets` and emits under each asset's **label**, not its
provider spelling. Two assets in *different* portfolios sharing a label produce one row per date
after dedupe: the bundle's price list is flat and always has been.

**Restore** fans one `prices[]` row out to every asset in the portfolios being restored whose label
matches, and to nothing outside them. `uq_assets_portfolio_symbol` makes that well-defined — one
asset per label per portfolio. `fx_rates` is never written by a restore (D4, D5 of the identity
spec).

**Two ordering facts, both load-bearing.** The replace-mode `DELETE FROM assets` in `restore.rs`
cascades into `asset_prices`; assets are inserted after it and prices after that, so the order is
already correct — the cascade clears the portfolio's history and the loop rebuilds it. (Cited by
name on purpose: the line numbers in the first draft of this section had rotted within a month.)

**One behaviour change to state plainly:** the price insert's `ON CONFLICT (symbol, date) DO
NOTHING` becomes `(asset_id, date)`, so **a bundle price whose symbol matches no restored asset is
dropped** rather than stored as an orphan. Pre-split it would have been inserted as a row no asset
claims. Restore becomes portfolio-scoped for prices, which is the ownership model this spec is
introducing, and it is a narrowing worth naming rather than discovering.

**`allow_price_restore`'s comment must be rewritten, not kept.** Its justification is that
`historical_prices` has no `owner_id`, so writing it is one tenant writing market data another
reads. Per-asset rows are transitively owned, so the leak is gone and the flag is now about "a
restore writes price history". Leaving the old comment would assert a hazard this change removes.

## 8. Verification

**Tests this change adds:**

- **Backfill, four cases**: a symbol claimed by two assets in two portfolios (fan-out), the
  two-spelling disagreement (`RAISE`, with the asset and both values in the message), an orphan
  (counted, dropped, migration succeeds), and an FX pair parsed to `(from, to)`.
- **Restore fan-out**: one bundle price, two portfolios in the bundle, two `asset_prices` rows.
- **Restore narrowing**: a bundle price for a symbol no restored asset holds produces no row.
- **The two-spelling retirement** (G2): after the split, writing a price under the label and then
  under the provider symbol for one asset-date leaves **one** row. This is the property slice 3
  exists to create and it has no analogue today. It landed as `price_uniqueness_test.rs` — the
  primary key rejects a second close for one `(asset_id, date)`, and the pricing layer's upsert
  replaces rather than appends — plus `a_bundle_cannot_double_insert_one_asset_close`. Worth
  recording that the property is now **structural**: `asset_prices` has no symbol column, so there
  is nothing left to spell two ways.
- **Isolation**: `tests/isolation_test.rs` gains an `asset_prices` case. `check_access_gate.sh`
  inspects only `src/api_routes` and cannot see a price table, so this test is the gate that can —
  the identity spec's §11 records it as owed and this is where it is paid.

**Gates that move:**

- `check_migrations.sh`: loses the `historical_prices` block entirely — the three `want` lines
  and three `want_notnull` at `:383-389`, and the `want_pk` at `:487` — and gains both new tables'
  columns and `want_pk`s. The header's table and column counts change again.
- `foreign_keys_test.rs`: seven FKs and one cascade become eight and two (§4).
- `check_sqlx_cache.sh`: the runtime-SQL residue count moves, because the cache queries' text
  changes. It turned out not to be pinned — the gate prints the number and does not compare it
  (`check_sqlx_cache.sh`, "macro-exempt runtime queries in src/"), so there was no figure to update
  and the count moved under the print.
- `check_no_symbol_pricing.sh`: **unchanged, and worth re-verifying rather than assuming.** Its
  rule is about the argument at the call; the calls now pass `asset.id` *and* the resolved symbol,
  so the label still cannot appear — but the signatures move underneath it.
- `check_pricing_seam.sh`: unchanged (no new `CurrencyService` construction).

## 9. Rollout

**Before deploying:** export a bundle and **verify it opens** (restore it into a scratch database,
or at least parse it). This step was advisory while `historical_prices` existed; it is the
recovery path now, because after `0008` the drop is irreversible and the bundle is the only copy
of anything.

**Then:** run `scripts/audit_price_keys.sh`, read the three numbers, and deploy. Two migration
files, one deploy. The app crashloops if the guard raises, with the reason in the log — which on
this deployment means drop and redeploy, and in CI means the gate caught a broken backfill before it
shipped.

**Rollback:** drop the database, deploy, reimport the last bundle. There is no other exit.

## 10. Risks

- **The drop is irreversible and everything above only makes it unsurprising.** The audit shows
  what will happen, the guard refuses a bad backfill, and the bundle is the recovery. None of
  them is a rollback.
- **Duplication.** One instrument in three portfolios stores its closes three times. Price rows
  are the bulk of the database, so this is the one cost that grows with portfolio count; D4
  recorded the judgement that at this scale nobody will observe it, and the price is the tenant
  hazard disappearing.
- **A disagreement `RAISE` can block a deploy** until someone looks. The audit exists so that is
  met before deploying rather than in a crashloop. A disagreement is **numeric**: two texts of one
  number are not a disagreement, and the audit says so in the same words the migration will. The
  residue of risk is a close that will not parse as a number at all — those are compared as text, so
  one junk row can hold a deploy, which is the intended cost of not guessing.
- **FX stays global and unpoliced** (§D4). The isolation improvement is for asset closes only.
- **The test churn is the largest single cost**, and it is where a careless change hides: the
  `seed_price` signature moves under nearly every pricing test, and a "fix" that deletes
  `pricing_outage_test`'s missing-ticker case to make the helper compile would remove the point of
  the test rather than preserve it (§6).
- **`close_price` stays `TEXT`**, so the truncation every reader already tolerates is unchanged
  by this spec — stated because a reader will ask.

## 11. Relationship to the identity spec

This spec implements its D4 and its §13 slice 3, and inherits three obligations it recorded:

1. The backfill joins on `asset_pricing_identity.provider_symbol` **as well as** `upper(symbol)` —
   because prices written after slice 1b are keyed by the provider spelling (§5, D3).
2. FX pair rows stay out of bundles (§7).
3. The restore remap for prices is this spec's work, deferred from D4 (§7).

It also completes what slice 1b started: 1b made one instrument able to hold two histories, and
this table change makes that impossible (§7, G2).

## 12. Out of scope, recorded

- **Renaming an asset.** No route writes `symbol`; when one exists, the `asset_id` key is what
  makes it safe, and that is this spec's contribution to that future work.
- **`stats_engine` valuing a delisted-but-open position at zero** — roadmap entry
  `delisted-open-position-valuation.md`.
- **The pair-prefetch over-refusal** — identity spec §10.2.
- **`(isin, exchange)` uniqueness needing `NULLS NOT DISTINCT`** — identity spec D1.
- **`close_price` as `NUMERIC`** — a separate change touching every reader and assertion.
- **O11** (who runs the migration) — still open in the identity spec's register. **O10** (the import
  endpoint) was answered on this branch by
  `2026-12-05-import-identity-resolution-design.md`; it is listed here only because this section was
  written before that landed.
