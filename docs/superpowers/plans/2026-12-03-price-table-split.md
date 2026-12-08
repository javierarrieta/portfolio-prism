# Price Table Split Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Split `historical_prices` into `asset_prices` (a close belongs to an asset) and `fx_rates` (a pair rate is market data), backfill, guard, and drop the old table — giving one instrument one history and removing the tenant-shared write hazard for asset closes.

**Architecture:** Seven tasks. Schema first without the drop, then the price layer's new asset-keyed functions alongside the old ones, then the call sites switch, then the old functions and the fixture helper go, then export/restore, then the drop. **Every commit is green**; the deploy is one startup because `sqlx::migrate!` runs both migrations in order.

**Tech Stack:** Rust (Rocket 0.5, SQLx 0.8, Postgres 18), bash for the audit script and the gates.

**Spec:** `docs/superpowers/specs/2026-12-03-price-table-split-design.md`. Read §4 (schema), §5 (backfill and guard), §6 (read/write path), §7 (export/restore), §8 (verification) alongside this plan.

**Status: executed 2026-12-05.** Tasks 1–6 landed on `docs/pricing-identity-spec` in `d8c254b..dc42efc`, one commit per task plus the fixes each one surfaced. Task 7 is a gate run and a hand-over, not a commit; its evidence is CI at the branch tip — `build-and-test` runs gates 1–11 in `AGENTS.md`'s order and `release-build` the twelfth — not a local run. Three steps did not land as written, and all three are recorded rather than tidied away, because the next reader will run them:

- **Task 1 Step 3** writes the new column pin as `want asset_prices asset_id int8`. That can never pass: `want` compares `information_schema.columns.data_type`, which reports `bigint`. The shipped `check_migrations.sh` says `want asset_prices asset_id bigint`; the snippet above is what was attempted.

- **Task 6 Step 3** expects its grep to come back empty. It returns 35 hits and every one is legitimate: the surviving function is still called `get_historical_prices`, and the rest is prose about the table that was dropped. What the step means — no SQL names `historical_prices` outside `migrations/0008` and `0009` — holds. The literal command does not, so do not read its output as a failure.
- **Task 7 Step 2** expects an empty diff for `docs/backup-schema/v2.json`, which can never be empty: the file is new on this branch (`570391b`), so the diff against `origin/main` is the whole file. The real check is that no field, type, `required` entry or `enum` moved after it was introduced, and that held — `b893671` changed two `description` strings, which `docs/backup-schema/README.md`'s policy says alter no validation outcome.

**Task 6's audit script no longer matches this plan.** It is described above as reporting counts
without changing anything. After review it was rewritten to apply `0008` to a throwaway copy of the
database and report the migration's own verdict, because those counts were a second implementation
of the migration's agreement rule and had already drifted from it — the audit stopped a deploy over
`100` beside `100.0` while the migration did not. The spec's §5 describes what ships.

## Global Constraints

- **The rollback is a nuke.** Drop the database, deploy, reimport the last bundle — **and that is an
  exit only while one user owns portfolios**, because a bundle is per-user (spec §1, §9). Before
  deploying, export a bundle **with `?include_prices=1`** and verify it restores **with
  `BACKUP_ALLOW_PRICE_RESTORE` on** and shows closes; the plain "verify it opens" passes on a bundle
  that would recover nothing.
- **`close_price` stays `TEXT`.** Changing it to `NUMERIC` would touch every reader and every assertion; it is not this change.
- **`symbol` stays a parameter of the price functions** alongside `asset_id`: the cache writes by asset, the provider is asked by symbol (slice 1b's separation).
- **The bundle format does not change.** `prices[]` stays label-keyed; `v2.json` does not move.
- **`get_rate(from, to, date)` keeps its signature and contract.**
- **`asset_id NOT NULL REFERENCES assets(id)`** means *no asset, no price row*. Any fixture that seeds a symbol with no asset must seed an asset instead, preserving the test's intent.
- **Twelve backend gates** at every commit, in `AGENTS.md`'s order.

## Review Focus

Five failure modes this change can hide. Each is pinned by a test in the task named beside it.

1. **A price written under one spelling and read under another** — the defect slice 3 exists to end. → Task 3, Task 4.
2. **The backfill deciding silently when two spellings disagree.** → Task 1.
3. **A restore creating a price row no asset claims**, or failing to fan one row out to two portfolios. → Task 5.
4. **A fixture that keeps compiling by seeding nothing** — `seed_price` moving to `asset_id` is where `pricing_outage_test`'s point could silently disappear. → Task 4.
5. **An `asset_prices` row read across tenants** — `check_access_gate.sh` cannot see a price table; `tests/isolation_test.rs` is the only gate that can. → Task 5.

---

## File Structure

| File | Responsibility | Task |
| --- | --- | --- |
| `migrations/0008_price_tables.sql` | create, backfill, guard (no drop) | 1 |
| `migrations/0009_drop_historical_prices.sql` | the drop | 6 |
| `scripts/audit_price_keys.sh` | what the backfill would do, before it does it | 1 |
| `src/services/currency_service.rs` | asset-keyed reads/writes + a separate pair function | 2, 4 |
| `src/api_routes/analytics.rs`, `src/engines/stats_engine.rs` | call sites | 3 |
| `tests/common/mod.rs` | `seed_price` takes an asset | 4 |
| `src/backup/{export,restore,mod}.rs` | bundle stays label-keyed; restore fans out | 5 |
| `scripts/check_migrations.sh`, `tests/foreign_keys_test.rs` | pins and the FK inventory | 1, 6 |

---

### Task 1: `0008` creates, backfills and guards — and the audit that previews it

**Spec:** §4, §5.

**Files:**
- Create: `backend_rust/migrations/0008_price_tables.sql`
- Create: `backend_rust/scripts/audit_price_keys.sh`
- Modify: `backend_rust/scripts/check_migrations.sh`
- Modify: `backend_rust/tests/foreign_keys_test.rs`
- Test: `backend_rust/tests/price_backfill_test.rs`

**Interfaces:**
- Produces: tables `asset_prices(asset_id, date, close_price)` PK `(asset_id, date)`, `fx_rates(currency_from, currency_to, date, close_price)` PK `(from, to, date)`. `historical_prices` **still exists and is still authoritative** after this task — nothing reads the new tables yet.

- [x] **Step 1: Write the migration**

```sql
-- 0008: the price tables, and a best-effort backfill. The old table STAYS.
-- 0009 drops it, in the same startup. Two files rather than one so each commit of the
-- code change can stay green: `sqlx::migrate!` runs every migration at boot, so a single
-- file that also dropped the table would force the schema change and every call site into
-- one commit.

CREATE TABLE asset_prices (
    asset_id    BIGINT NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    date        DATE   NOT NULL,
    close_price TEXT   NOT NULL,
    PRIMARY KEY (asset_id, date)
);

CREATE TABLE fx_rates (
    currency_from TEXT NOT NULL,
    currency_to   TEXT NOT NULL,
    date          DATE NOT NULL,
    close_price   TEXT NOT NULL,
    PRIMARY KEY (currency_from, currency_to, date)
);

-- FX first: it is the half that needs no asset, so a failure here cannot be confused
-- with a symbol that matched nothing.
INSERT INTO fx_rates (currency_from, currency_to, date, close_price)
SELECT upper(substr(symbol, 1, 3)), upper(substr(symbol, 4, 3)), date, close_price
FROM historical_prices
WHERE upper(symbol) ~ '^[A-Z]{6}=X$'
ON CONFLICT DO NOTHING;

-- Asset closes. An asset accepts two spellings: its label, and its resolved provider
-- symbol when it has one. The provider spelling wins where both exist (spec D3); where
-- they DISAGREE the migration raises, because a silent choice here is a wrong number on
-- a tax document.
DO $$
DECLARE
    conflict record;
    stranded bigint;
BEGIN
    FOR conflict IN
        SELECT a.id, a.symbol, i.provider_symbol, lp.date, lp.close_price AS label_close,
               pp.close_price AS provider_close
        FROM assets a
        JOIN asset_pricing_identity i ON i.asset_id = a.id
        JOIN historical_prices lp
          ON upper(lp.symbol) = upper(a.symbol)
        JOIN historical_prices pp
          ON upper(pp.symbol) = upper(i.provider_symbol) AND pp.date = lp.date
        WHERE lp.close_price <> pp.close_price
        ORDER BY a.id, lp.date
    LOOP
        RAISE EXCEPTION 'asset % (%): label close % and provider close % disagree on %',
            conflict.id, conflict.symbol, conflict.label_close, conflict.provider_close,
            conflict.date;
    END LOOP;

    -- Provider spelling where there is one, the label otherwise. `DISTINCT ON` picks one
    -- row per (asset, date) deterministically: the provider spelling sorts first.
    INSERT INTO asset_prices (asset_id, date, close_price)
    SELECT DISTINCT ON (a.id, hp.date) a.id, hp.date, hp.close_price
    FROM assets a
    LEFT JOIN asset_pricing_identity i ON i.asset_id = a.id
    JOIN historical_prices hp
      ON upper(hp.symbol) = upper(COALESCE(i.provider_symbol, a.symbol))
      OR (i.provider_symbol IS NULL AND upper(hp.symbol) = upper(a.symbol))
    ORDER BY a.id, hp.date, (upper(hp.symbol) = upper(COALESCE(i.provider_symbol, ''))) DESC
    ON CONFLICT DO NOTHING;

    -- Guard: an FX-shaped row that produced no fx_rates row.
    SELECT count(*) INTO stranded
    FROM historical_prices hp
    WHERE upper(hp.symbol) ~ '^[A-Z]{6}=X$'
      AND NOT EXISTS (
          SELECT 1 FROM fx_rates f
          WHERE f.currency_from = upper(substr(hp.symbol, 1, 3))
            AND f.currency_to   = upper(substr(hp.symbol, 4, 3))
            AND f.date = hp.date);
    IF stranded > 0 THEN
        RAISE EXCEPTION 'fx backfill left % pair row(s) behind', stranded;
    END IF;
END $$;
```

- [x] **Step 2: Apply it, and watch the guard work**

```bash
cd backend_rust && sqlx migrate run --no-dotenv
bash scripts/check_migrations.sh
```
Expected: migrate succeeds; `check_migrations.sh` FAILS, because the header count and the pins no longer describe the schema. That failure is the next step's work.

- [x] **Step 3: Pin the new tables, keep the old pins**

In `scripts/check_migrations.sh`, add beside the existing `historical_prices` block (`:383-389`) — which stays, because that table still exists:

```sh
# --- asset_prices ----------------------------------------------------------------
want asset_prices asset_id    int8
want asset_prices date        date
want asset_prices close_price text
want_notnull asset_prices asset_id
want_notnull asset_prices date
want_notnull asset_prices close_price
want_pk asset_prices "PRIMARY KEY (asset_id, date)"

# --- fx_rates --------------------------------------------------------------------
want fx_rates currency_from text
want fx_rates currency_to   text
want fx_rates date          date
want fx_rates close_price   text
want_pk fx_rates "PRIMARY KEY (currency_from, currency_to, date)"
```

Update the header's column and table counts from the script's own output. Do **not** remove the `historical_prices` pins: Task 6 removes them, in the commit that drops the table.

- [x] **Step 4: Update the FK inventory**

`tests/foreign_keys_test.rs:103` asserts seven FKs and one cascade. `asset_prices` adds an eighth, cascading. Add it to `expected` in constraint-name order and rename the test to `the_schema_has_exactly_eight_foreign_keys_and_two_of_them_cascade`; extend its doc comment: the second cascade is the same argument as the first — a derived table whose rows outlive their parent is not a record of anything.

- [x] **Step 5: Write the backfill tests**

`tests/price_backfill_test.rs`, driven the way `tests/migration_type_check_test.rs` does it — `include_str!` the migration against a database created at `0007`, because `test_db::test_pool` runs `sqlx::migrate!` and would apply `0008` before a test body could seed.

Four cases:

```rust
// 1. fan-out: one symbol, two assets in two portfolios -> two asset_prices rows
// 2. disagreement: label 100, provider 120 on one date -> the migration RAISEs, message
//    naming the asset, both values and the date
// 3. orphan: a symbol no asset claims -> no row, migration succeeds
// 4. FX: EURUSD=X on a date -> fx_rates('EUR','USD',date)
```

- [x] **Step 6: Write the audit script**

`scripts/audit_price_keys.sh`, modelled on `scripts/audit_asset_symbols.sh`: it reports, without changing anything, (a) how many asset-date pairs have two spellings **and disagree** — the rows that will `RAISE`; (b) how many rows match no asset; (c) how many are FX-shaped and how many of those parse. Print each count and the first ten conflicted rows. Exit 0 always: this is a report, not a gate.

- [x] **Step 7: Run the audit and the tests**

```bash
bash scripts/audit_price_keys.sh
cargo test --test price_backfill_test
cargo test --test foreign_keys_test
bash scripts/check_migrations.sh
cargo test
```

- [x] **Step 8: Commit**

```bash
git add migrations/0008_price_tables.sql scripts/audit_price_keys.sh scripts/check_migrations.sh \
        tests/foreign_keys_test.rs tests/price_backfill_test.rs
git commit -m "feat(schema): 0008 adds asset_prices and fx_rates, and backfills them

The old table stays for now: 0009 drops it in the same startup. Two files rather than one so
each commit of the code change can stay green, since sqlx::migrate! runs everything at boot.

The backfill raises when an asset's label close and provider-symbol close disagree on a date,
rather than choosing: a silent choice there is a wrong number on a tax document. Orphans are
counted and dropped, not raised on - a deleted asset's prices are legitimately orphaned.

The audit script reports the same three numbers before you run it."
```

---

### Task 2: The price layer's asset-keyed functions, alongside the old ones

**Spec:** §6.

**Files:**
- Modify: `backend_rust/src/services/currency_service.rs`
- Test: same file's `mod tests`

**Interfaces:**
- Produces: `get_price(asset_id, symbol, isin, pool)`, `get_historical_prices(asset_id, symbol, start, end, pool)`, `get_historical_rates(from, to, start, end, pool)`, private `price_from_db`, `prices_from_db`, `cache_price(asset_id, …)`. **The old symbol-keyed functions stay** so the tree still compiles; Task 4 deletes them.

- [x] **Step 1: Write the failing tests**

Three, in `currency_service.rs`'s `mod tests`:

```rust
#[tokio::test]
async fn a_cached_close_is_found_by_asset_not_by_symbol() {
    // Two assets that share a symbol in different portfolios must not share a cache row:
    // that is the isolation the old table could not express.
    let (asset_a, asset_b) = seed_two_assets_same_symbol().await;
    assert_eq!(cache_price(&pool, asset_a, "AAA", day("2024-03-01"), dec("100")).await, ());
    assert_eq!(cached_close(&pool, asset_a, day("2024-03-01")).await, Some(dec("100")));
    assert_eq!(cached_close(&pool, asset_b, day("2024-03-01")).await, None,
        "one asset's cache row is not another's");
}

#[tokio::test]
async fn one_instrument_stops_accumulating_two_histories() {
    // The defect slice 3 exists to end: 1b wrote some closes under the label and some under
    // the resolved provider symbol, and both survived. Keyed by asset, the second write for
    // a date replaces the first instead of adding a parallel row.
    let asset = seed_asset_with_identity("AAA", "AAA.DE").await;
    cache_price(&pool, asset, "AAA", day("2024-03-01"), dec("100")).await;
    cache_price(&pool, asset, "AAA.DE", day("2024-03-01"), dec("101")).await;
    assert_eq!(cached_row_count(&pool, asset).await, 1, "one row per asset-date, whatever the spelling");
    assert_eq!(cached_close(&pool, asset, day("2024-03-01")).await, Some(dec("101")),
        "the later write wins");
}

#[tokio::test]
async fn a_pair_rate_is_keyed_by_currency_codes() {
    // 'EURUSD=X' is the provider's spelling and must not reach the table.
    seed_rate(&pool, "EUR", "USD", day("2024-03-01"), dec("1.08")).await;
    assert_eq!(rate_from_db(&pool, "EUR", "USD", day("2024-03-01")).await.unwrap(), Some(dec("1.08")));
    let spellings: Vec<String> = sqlx::query_scalar("SELECT currency_from || currency_to FROM fx_rates")
        .fetch_all(&pool).await.unwrap();
    assert_eq!(spellings, vec!["EURUSD".to_string()], "the pair, not the provider's ticker");
}
```

*(The three helpers the tests call — `seed_two_assets_same_symbol`, `seed_asset_with_identity`, `cached_row_count`, `seed_rate` — go in the same `mod tests` and use raw SQL against the new tables.)*

- [x] **Step 2: Run and watch them fail**

Run: `cargo test --lib services::currency_service::tests::a_cached_close_is_found_by_asset`
Expected: FAIL to compile — no asset-keyed functions exist.

- [x] **Step 3: Implement them**

Add, leaving the old ones in place:

```rust
/// A close for one asset on one date, from the cache only.
async fn price_from_db(asset_id: i64, date: NaiveDate, pool: &DbPool) -> Result<Option<Decimal>> {
    let row: Option<(String,)> = sqlx::query_as(
        "SELECT close_price FROM asset_prices WHERE asset_id = $1 AND date = $2")
        .bind(asset_id).bind(date).fetch_optional(pool).await
        .map_err(|e| PricingError::ProviderUnavailable(e.to_string()))?;
    Ok(row.map(|(p,)| crate::db_types::str_to_decimal(&p)))
}

/// Every stored close for one asset inside a window, ascending.
pub(crate) async fn prices_from_db(asset_id: i64, start: NaiveDate, end: NaiveDate, pool: &DbPool)
    -> Result<Vec<(NaiveDate, Decimal)>>
{
    let rows: Vec<(NaiveDate, String)> = sqlx::query_as(
        "SELECT date, close_price FROM asset_prices
          WHERE asset_id = $1 AND date >= $2 AND date <= $3 ORDER BY date")
        .bind(asset_id).bind(start).bind(end).fetch_all(pool).await?;
    Ok(rows.into_iter().map(|(d, p)| (d, crate::db_types::str_to_decimal(&p))).collect())
}

/// Write one close for one asset. `symbol` is the spelling it was fetched under and is not
/// part of the key: the key is the asset, which is why two spellings of one instrument can
/// no longer accumulate two histories.
async fn cache_price(&self, asset_id: i64, symbol: &str, date: NaiveDate, price: Decimal, pool: &DbPool) {
    let _ = symbol;
    let _ = sqlx::query(
        "INSERT INTO asset_prices (asset_id, date, close_price) VALUES ($1, $2, $3)
         ON CONFLICT (asset_id, date) DO UPDATE SET close_price = excluded.close_price")
        .bind(asset_id).bind(date).bind(price.to_string()).execute(pool).await;
}
```

`get_price`/`get_historical_prices` mirror their old bodies with `price_from_db`/`prices_from_db`
and `cache_price(asset_id, …)` substituted, and `get_historical_rates(from, to, …)` mirrors
`get_historical_prices`' old body against `fx_rates`, building the provider URL from
`fx_symbol(from, to)`.

- [x] **Step 4: Run the three tests, then the service suite**

Run: `cargo test --lib services::currency_service`
Expected: PASS. The old tests still pass because the old functions still point at `historical_prices`.

- [x] **Step 5: Commit**

```bash
git commit -m "feat(pricing): asset-keyed price functions beside the symbol-keyed ones

The cache writes by asset and the provider is still asked by symbol - slice 1b's separation,
unchanged. Keyed by asset, two spellings of one instrument land on one (asset_id, date) row, so
the parallel histories 1b created become impossible.

fx_rates is a separate function rather than a mode of the asset one: an asset id in a pair
position should be a compile error, not a runtime bug."
```

---

### Task 3: The call sites switch

**Spec:** §6.

**Files:**
- Modify: `backend_rust/src/api_routes/analytics.rs` (three sites, including `resolve_close`)
- Modify: `backend_rust/src/engines/stats_engine.rs` (five sites)

**Interfaces:**
- Consumes: Task 2's asset-keyed functions.
- Produces: no new interface. `resolve_close` gains `asset_id`.

- [x] **Step 1: Write the failing test**

In `tests/tax_report_test.rs`, one test proving the read follows the asset and not the spelling:

```rust
#[tokio::test]
async fn a_close_cached_under_the_label_is_read_for_the_asset_that_fetched_it() {
    // Before the split, a close cached under 'AAA' was invisible to a report that asked for
    // 'AAA.DE'. Keyed by asset, the spelling stops mattering.
    let (pool, user, port_id, asset_id) = fixture_with_identity("AAA", "AAA.DE").await;
    // Inline SQL, not a helper: `seed_price` still takes a symbol at this point in the plan
    // and Task 4 converts it. A helper invented here would be a name the tree does not have.
    sqlx::query("INSERT INTO asset_prices (asset_id, date, close_price) VALUES ($1, $2, $3)")
        .bind(asset_id).bind(day("2024-03-29")).bind("120.0")
        .execute(&pool).await.unwrap();
    // The report asks the provider for AAA.DE; the close it uses came from AAA's row.
    let report = run_report(port_id, "2024-03-31").await;
    assert_eq!(report["asset_totals"][0]["market_value"], "1200");
}
```

- [x] **Step 2: Run and watch it fail**

Run: `cargo test --test tax_report_test a_close_cached_under_the_label`
Expected: FAIL — the report reads `historical_prices` by symbol, so it finds nothing.

- [x] **Step 3: Switch the call sites**

`analytics.rs`: `get_price(asset.id, price_symbol, asset.isin.as_deref(), pool)`; `resolve_close` gains an `asset_id: i64` parameter and calls `get_historical_prices_from_db` → `prices_from_db(asset_id, …)`; the pair prefetch calls `get_historical_rates(&asset.currency, &portfolio.base_currency, …)` instead of `get_historical_prices(fx_pair, …)`.

`stats_engine.rs`: the historical fetch, the DB fallback and the current-price backfill all take `asset.id` first; `get_rate` calls are unchanged (spec §6).

- [x] **Step 4: Run the affected suites**

Run: `cargo test --test tax_report_test && cargo test --test analytics_test && cargo test --test fx_pricing_test`
Expected: PASS.

- [x] **Step 5: Commit**

```bash
git commit -m "refactor(pricing): the report and the series read closes by asset

resolve_close gains an asset_id; the pair prefetch moves to get_historical_rates. get_rate is
untouched, because a pair rate was never keyed by an asset."
```

---

### Task 4: The old functions go, and every fixture moves with them

**Spec:** §6's last paragraphs, Review Focus 4.

**Files:**
- Modify: `backend_rust/src/services/currency_service.rs` (delete the symbol-keyed functions)
- Modify: `backend_rust/tests/common/mod.rs` (`seed_price` takes an asset)
- Modify: every pricing test that seeds a price (~20 call sites across `analytics_test`, `backup_test`, `price_uniqueness_test`, `tax_report_test`, `split_sync_throttle_test`, `fx_pricing_test`, `pricing_outage_test`)
- Modify: `backend_rust/src/engines/tax_engine.rs`'s `mod tests` (`seed_fx` and `seed_price` fixtures)

**Interfaces:**
- Produces: `pub async fn seed_price(pool: &DbPool, asset_id: i64, date: NaiveDate, close: &str)` and `pub async fn seed_rate(pool: &DbPool, from: &str, to: &str, date: NaiveDate, close: &str)`.

- [x] **Step 1: Change `seed_price` and watch the tree fail to compile**

```rust
pub async fn seed_price(pool: &DbPool, asset_id: i64, date: NaiveDate, close: &str) {
    sqlx::query(
        "INSERT INTO asset_prices (asset_id, date, close_price) VALUES ($1, $2, $3)
             ON CONFLICT (asset_id, date) DO UPDATE SET close_price = excluded.close_price")
        .bind(asset_id).bind(date).bind(close).execute(pool).await.unwrap();
}

pub async fn seed_rate(pool: &DbPool, from: &str, to: &str, date: NaiveDate, close: &str) {
    sqlx::query(
        "INSERT INTO fx_rates (currency_from, currency_to, date, close_price) VALUES ($1, $2, $3, $4)
             ON CONFLICT (currency_from, currency_to, date) DO UPDATE SET close_price = excluded.close_price")
        .bind(from).bind(to).bind(date).bind(close).execute(pool).await.unwrap();
}
```

Delete the symbol-keyed price functions from `currency_service.rs` in the same step; the compiler now names every caller.

- [x] **Step 2: Fix the call sites the compiler names**

Mechanical: a test that seeded `("AAA", date, "100")` now seeds `(asset_id, date, "100")`, and a test that seeded `"EURUSD=X"` seeds `seed_rate(&pool, "EUR", "USD", …)`.

**One of them is not mechanical, and it is the point of this task.** `pricing_outage_test` seeds a symbol the provider does not know, to prove an unpriceable asset is refused rather than reported as an outage. It becomes **an asset whose symbol the provider does not know** — the asset row is seeded, the prices are not, and the assertion is unchanged. Deleting the case to make the helper compile would remove the test's reason for existing; a compile that `grep`s clean and a test that still checks nothing is the failure this step exists to catch.

- [x] **Step 3: Run the whole suite**

Run: `cargo test`
Expected: PASS, with `price_uniqueness_test` rewritten (its subject was the old PK) to assert the new one: two writes for one asset-date leave one row; two assets with one symbol keep separate rows.

- [x] **Step 4: Commit**

```bash
git commit -m "refactor(pricing): remove the symbol-keyed cache, and seed prices by asset

seed_price takes an asset, so 'no asset, no price row' is a rule the fixtures obey rather than
one they work around. pricing_outage_test keeps its missing-ticker case as an asset whose symbol
the provider does not know - the test's point, not a deleted line."
```

---

### Task 5: Export and restore keep the bundle label-keyed

**Spec:** §7.

**Files:**
- Modify: `backend_rust/src/backup/export.rs` (`prices_for`)
- Modify: `backend_rust/src/backup/restore.rs` (the price loop at `:398-420`)
- Modify: `backend_rust/src/backup/mod.rs` (`allow_price_restore`'s comment)
- Modify: `backend_rust/tests/isolation_test.rs`

**Interfaces:**
- Produces: `export` reads `asset_prices` joined to `assets` and emits under the asset's **label**; `restore` inserts into `asset_prices` for every restored asset whose label matches the bundle row.

- [x] **Step 1: Write the failing tests**

In `tests/backup_test.rs`:

```rust
#[tokio::test]
async fn a_bundle_price_fans_out_to_the_portfolio_that_holds_the_symbol() {
    // One price row in the bundle, one asset in each of two portfolios: two rows after the
    // restore. §11 of the identity spec records the rule and this pins it.
}

#[tokio::test]
async fn a_bundle_price_for_a_symbol_the_portfolio_does_not_hold_writes_nothing() {
    // Restore becomes portfolio-scoped for prices. Before the split this created a row no
    // asset claimed.
}
```

In `tests/isolation_test.rs`, one case: an `asset_prices` row belonging to another tenant's
asset is not readable through any route, and `check_access_gate.sh` cannot prove it — this test
is the gate that can (identity spec §11 owes it).

- [x] **Step 2: Run and watch them fail**

Run: `cargo test --test backup_test a_bundle_price_fans_out`
Expected: FAIL — restore writes `historical_prices`.

- [x] **Step 3: Implement**

`export.rs`: `prices_for` takes the portfolio's assets and reads

```sql
SELECT a.symbol, ap.date, ap.close_price
FROM asset_prices ap JOIN assets a ON a.id = ap.asset_id
WHERE ap.asset_id = ANY($1) ORDER BY a.symbol, ap.date
```

emitting `BundlePrice { symbol: label, … }` and deduping `(symbol, date)` when two assets in the
bundle share a label.

`restore.rs`: keep the existing order (`DELETE FROM assets` at `:281` cascades, assets at `:339`,
prices at `:409`); the insert becomes

```rust
"INSERT INTO asset_prices (asset_id, date, close_price)
 SELECT a.id, $2, $3 FROM assets a
  WHERE upper(a.symbol) = upper($1) AND a.portfolio_id = ANY($4)
 ON CONFLICT (asset_id, date) DO NOTHING"
```

with `$4` the portfolios being restored. `DO NOTHING` still: a bundle fills gaps and cannot
overwrite what is cached.

`mod.rs`: rewrite `allow_price_restore`'s comment — the hazard it names (`no owner_id`) is gone;
the flag now means "a restore writes price history", which is a smaller claim.

- [x] **Step 4: Run the backup suites**

Run: `cargo test --test backup_test && cargo test --test backup_detail_test && cargo test --test isolation_test`
Expected: PASS.

- [x] **Step 5: Commit**

```bash
git commit -m "feat(backup): prices are exported by label and restored per asset

The bundle format does not move: prices[] stays label-keyed, so v2.json is untouched and no
upgrader is owed. Restore fans one row out to every asset in the restoring portfolios, which
newly means a bundle price for a symbol the portfolio does not hold writes nothing - a narrow
improvement over creating an orphan.

allow_price_restore's comment is rewritten: per-asset rows are transitively owned, so the leak it
described is gone."
```

---

### Task 6: `0009` drops the old table, and the gates follow

**Spec:** §8's gate list.

**Files:**
- Create: `backend_rust/migrations/0009_drop_historical_prices.sql`
- Modify: `backend_rust/scripts/check_migrations.sh` (remove the old pins)
- Modify: `backend_rust/tests/foreign_keys_test.rs` (if any FK reference remains)
- Modify: `backend_rust/tests/price_uniqueness_test.rs` (already rewritten in Task 4; confirm)
- Modify: `.sqlx/` (regenerate)
- Modify: `backend_rust/scripts/check_sqlx_cache.sh` (if its residue count is pinned)

- [x] **Step 1: Write the drop**

```sql
-- 0009: the old table's job is done. 0008 created the new tables and filled them; the code
-- reads and writes those. Dropping here rather than in 0008 keeps every commit between them
-- green - and both migrations still run in the same startup, so the deployment sees one
-- irreversible step, which is what its rollback ("nuke and reimport the last bundle") assumes.
DROP TABLE historical_prices;
```

- [x] **Step 2: Remove the old pins and regenerate the cache**

Delete the `historical_prices` block (`:383-389`) and its `want_pk` (`:487`) from
`check_migrations.sh`, and update the header counts from the script's own output.

```bash
cd backend_rust && export DATABASE_URL=… && cargo sqlx prepare -- --all-targets
```
Expected: the cache changes, because queries that named `historical_prices` are gone and the new ones were added in Tasks 2–5.

- [x] **Step 3: Prove nothing still names the table**

```bash
grep -rn "historical_prices" src/ tests/ migrations/0009* | grep -v "^migrations/0009"
```
Expected: no hits in `src/` or `tests/`; only `0009` and historical migrations mention it.

**As run:** 35 hits, all of them the surviving function name `get_historical_prices` or prose about the dropped table — no SQL names it. Grep for the statements instead: `grep -rnE "(FROM|INTO|UPDATE|DROP TABLE) historical_prices" src/ tests/` answers the question this step is actually asking.

- [x] **Step 4: Run everything**

Run: `cargo test && bash scripts/check_migrations.sh && bash scripts/check_sqlx_cache.sh && bash scripts/check_no_symbol_pricing.sh`
Expected: PASS. `check_no_symbol_pricing.sh` is unchanged by design (spec §8) — verify rather than assume.

- [x] **Step 5: Commit**

```bash
git commit -m "feat(schema): 0009 drops historical_prices

0008 filled the new tables and the code reads them; this removes the old one. Removing the
pins in the same commit is what keeps check_migrations.sh honest - it inspects a database, not
the migrations directory, so a stale pin passes against a stale schema."
```

---

### Task 7: Gates, artifacts, and the pre-deploy runbook

**No commit; this is the gate run and the hand-over.**

- [x] **Step 1: All twelve gates, in `AGENTS.md`'s order**

**As run:** in CI at the branch tip, not locally — `build-and-test` is green through `cargo build --release`'s sibling job `release-build`, and every gate below appears in `.github/workflows/ci.yml` in this order.

```bash
cd backend_rust
sqlx migrate run --no-dotenv
cargo sqlx prepare --check -- --all-targets
cargo test
bash scripts/check_access_gate.sh
bash scripts/check_pricing_seam.sh
bash scripts/check_no_symbol_pricing.sh
bash scripts/check_backup_portability.sh
bash scripts/check_upload_path.sh
bash scripts/check_migrations.sh
bash scripts/check_sqlx_cache.sh
cargo clippy --all-targets
cargo build --release
```

- [x] **Step 2: Artifacts that must NOT have moved**

```bash
git diff --stat $(git merge-base origin/main HEAD)..HEAD -- docs/backup-schema/v2.json
```
Expected: empty. The bundle format did not change (G4). If it moved, the restore path leaked a format change.

**As run:** the command cannot return empty — `v2.json` is created by this branch (`570391b`), so the diff against `origin/main` is the whole file. Compared against its own introduction instead, it moved once: `b893671`, two `description` strings, no field, type, `required` entry or `enum`. G4 holds.

- [x] **Step 3: The pre-deploy sequence, written down for the operator**

1. `--print-backup-schema` is unchanged; export a bundle and **verify it opens** (restore into a
   scratch database).
2. Run `scripts/audit_price_keys.sh` and read the three counts. A non-zero disagreement count
   means the migration will raise: fix those rows or accept a reimport.
3. Deploy. Both migrations run in one startup; if the guard raises, the app crashloops with the
   reason in the log.
4. Rollback, if needed: drop the database, deploy, reimport the bundle from step 1.

---

## Self-Review

**Spec coverage.** §4 → Task 1. §5 → Task 1 (including the four backfill cases). §6 → Tasks 2, 3, 4. §7 → Task 5. §8 → Tasks 1, 4, 6 and 7. §9 → Task 7's runbook. §10's risks land as tests where they can (duplication is accepted, not tested; the disagreement raise is Task 1 case 2; the fixture churn is Task 4). §11's three inherited obligations → §5's join, Task 5's no-FX-restore, Task 5's remap.

**Placeholders.** None. Two values are computed rather than copied: `check_migrations.sh`'s header counts (from the script's own output) and the `.sqlx` residue count (from `check_sqlx_cache.sh`). Both say so.

**Type consistency.** `cache_price(asset_id, symbol, …)` keeps `symbol` unused-but-present in Task 2, and Task 4 removes it if nothing reads it — check rather than assume. `seed_price(pool, asset_id, date, close)` is defined in Task 4; Task 3's test seeds with inline SQL because at that point `seed_price` still takes a symbol, and inventing a second helper name would leave the tree with a symbol the plan invented and the code never had.

**Review Focus coverage.** 1 → Task 2's second test (two spellings, one row). 2 → Task 1's disagreement case. 3 → Task 5's two restore tests. 4 → Task 4's `pricing_outage_test` instruction. 5 → Task 5's isolation case.

**One sequencing note for the executor.** Tasks 2 and 4 both touch `cache_price`, and Task 3's test needs a seeding helper that Task 4 defines. If executing out of order, read the interfaces blocks: Task 2 adds, Task 3 switches, Task 4 deletes.
