# Move Assets Between Portfolios Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Implement the move-assets-and-provenance design in `docs/superpowers/specs/2026-12-31-move-assets-between-portfolios-design.md` — immutable transaction provenance, the atomic move/merge API, portfolio-delete conflicts, backup v3, and the move UI.

**Architecture:** Nine tasks. Provenance lands in the schema and every existing transaction write/read path first, then the API payloads and frontend display, then the pure move/merge service, its HTTP route, portfolio deletion conflicts, the move UI, and backup v3. **Every commit keeps the tree green**; no provider call is added to move/merge.

**Tech Stack:** Rust (Rocket 0.5, SQLx 0.8, Postgres 18), `rust_decimal`, `utoipa`, React + TypeScript + Vitest/MSW, bash gates.

**Spec:** `docs/superpowers/specs/2026-12-31-move-assets-between-portfolios-design.md`. Read §3–§14 alongside this plan. The spec is the authority when this plan and a comment disagree.

## Global Constraints

- **Same-user, whole-asset transfers only.** No cross-user transfers, no partial quantities, no transaction selection (`D1`, `D2`).
- **One request moves one asset.** With a collision, merge under the chosen survivor: destination wins by default, source optional; without a collision, the source asset survives regardless of `collision_survivor` (`D3`, `D4`).
- **A move does not create a BUY, SELL, or SPLIT.** Quantities, prices, fees, dates, and provenance of retained transactions are unchanged; exact duplicate split removal is the only exception (`§4`, `§5.3`).
- **Cross-currency reparent is allowed.** Merge requires matching normalized asset currency, normalized venue, matching ISIN rules, and identical effective split-sync provider symbol (`§5.1`).
- **Provenance is immutable.** `transactions.provenance_portfolio_id BIGINT NOT NULL REFERENCES portfolios(id) ON DELETE RESTRICT`; backfill from the asset's current portfolio; derive in every non-restore write path; never infer from the asset's current portfolio when displaying (`§6.1`, `§6.2`).
- **Move locks** source/destination portfolio rows in ascending portfolio-ID order, then every asset row in both portfolios in ascending asset-ID order; post-lock revalidation failures return `409`; retryable DB failures (`40001`, `40P01`, `55P03`, `57014`, `PoolTimedOut`) return `503` with `Retry-After: 2` (`§7.2`, `§8`).
- **Move error contract:** every handler error body is `ApiError { error: &'static str, detail: String, transactions?: i64 }`; malformed JSON is parsed through an explicit guard/route body reader, not Rocket's default `Json<T>` rejection (`§7.1`, `§8`).
- **Portfolio delete conflicts:** provenance first returns `409 portfolio_provenance_references` with the referencing transaction count; otherwise an asset-content conflict returns `409 portfolio_has_assets`; only the provenance FK constraint maps to the provenance response (`§11`).
- **Backup v3:** `provenance_portfolio_ref` is required on every transaction; v1/v2/v3 accepted; v1/v2 upgrader uses the containing portfolio ref; export closure runs inside the same `REPEATABLE READ` build snapshot; restore inserts all portfolios first and maps refs to new portfolio IDs; replace deletes transactions before portfolios (`§12`). `docs/backup-schema/v2.json` is frozen with SHA-256 `68f2d409c2ad657d344e5e5cf29d0d869890d956837f4371db26fe5ec39bbe9c`.
- **All IDs are `i64`.** Do not narrow portfolio, asset, transaction, or provenance IDs anywhere.
- **Twelve backend gates** at every commit, in `AGENTS.md` order, plus frontend lint/typecheck/tests. Regenerate `.sqlx/` with `cargo sqlx prepare -- --all-targets` after SQL changes.

## Review Focus

Five failure modes this feature can hide; each is pinned by a named test in the task beside it.

1. **Merge rematching existing sells** — pooling two histories lets a destination SELL consume a losing-asset BUY lot, changing historical realized P&L, cost basis, and lot attribution even without FX. → Task 4, Task 9.
2. **Duplicate split on the same UTC day** — exact duplicates must collapse to the surviving row/provenance; non-duplicates must roll back; legacy split spellings are matched with `upper(btrim(type)) = 'SPLIT'`. → Task 1, Task 2, Task 4.
3. **Concurrent writes and rollback** — concurrent move/transaction insert/delete/replace must not leave a partial merge, and lock/serialization/timeout failures must map to retryable `503`, not `500`. → Task 4, Task 5, Task 9.
4. **Provenance inferred from current portfolio** — moved transactions retain their original provenance across move, payloads, tax lots/matches, reports, CSV, export, and restore; names come from `portfolios` at read time and track renames. → Task 2, Task 4, Task 8.
5. **Portfolio delete conflict ambiguity** — empty-after-move portfolios must report provenance references with count, while asset-containing portfolios without provenance still report the existing asset conflict; the UI must show the right message for both. → Task 6.

---

## File Structure

| File | Responsibility | Task |
| --- | --- | --- |
| `backend_rust/migrations/0010_transaction_provenance.sql` | add/backfill/NOT NULL/index/RESTRICT FK | 1 |
| `backend_rust/src/models.rs` | `Transaction` carries provenance ID and looked-up name | 1 |
| `backend_rust/src/services/transactions.rs`, `services/currency_service.rs`, `backup/restore.rs` | write provenance on every existing insert path | 1 |
| `backend_rust/scripts/check_migrations.sh`, `tests/foreign_keys_test.rs` | schema pins and nine-FK inventory | 1 |
| `backend_rust/src/schemas.rs` | provenance fields on payloads; `base_currency` on `PortfolioOut`; move DTOs | 2, 4 |
| `backend_rust/src/engines/tax_engine.rs`, `api_routes/analytics.rs`, `api_routes/portfolios.rs`, `api_routes/transactions.rs`, `report_csv.rs` | propagate provenance and export CSV columns | 2 |
| `frontend/src/types.ts`, `utils/decimal.ts`, `components/TransactionLedger.tsx`, `components/ReportControls.tsx` | display provenance and expose `base_currency` | 3 |
| `backend_rust/src/services/move_assets.rs` | collision rules, locks, reparent/merge, split dedupe | 4 |
| `backend_rust/src/api_routes/portfolios.rs`, `lib.rs`, `openapi.rs` | move route, `ApiFailure` responder, delete conflicts | 5, 6 |
| `frontend/src/components/MoveAssetDialog.tsx`, `PortfolioDetail.tsx`, `App.tsx`, `utils/portfolioDelete.ts` | two-step move UI and delete-conflict messaging | 6, 7 |
| `backend_rust/src/backup/{mod,export,restore,schema}.rs`, `docs/backup-schema/v3.json`, `.github/workflows/ci.yml` | backup v3 format, closure, restore map, pins/CI | 8 |
| `backend_rust/tests/*`, `frontend/src/test/*` | acceptance and regression coverage | 1–8 |

---

### Task 1: Provenance schema, write paths, and existing rows

**Spec:** §3, §6.1, §7.2, §12.3, §14.

**Files:**
- Create: `backend_rust/migrations/0010_transaction_provenance.sql`
- Create: `backend_rust/tests/provenance_migration_test.rs`
- Modify: `backend_rust/src/models.rs`
- Modify: `backend_rust/src/services/transactions.rs`
- Modify: `backend_rust/src/services/currency_service.rs`
- Modify: `backend_rust/src/backup/restore.rs`
- Modify: `backend_rust/src/api_routes/{portfolios,transactions,analytics}.rs`
- Modify: `backend_rust/src/agent/tools.rs`
- Modify: `backend_rust/tests/{common/mod.rs,foreign_keys_test.rs,backup_detail_test.rs,split_sync_endpoint_test.rs,decimal_migration_test.rs,backup_test.rs,access_test.rs,mcp_mount_test.rs,analytics_test.rs,fx_pricing_test.rs,tax_report_test.rs,pricing_outage_test.rs}`
- Modify: `backend_rust/src/engines/{tax_engine.rs,stats_engine.rs}` (test literals only)
- Modify: `backend_rust/scripts/check_migrations.sh`
- Modify: `backend_rust/tests/foreign_keys_test.rs`

**Interfaces:**
- `models::Transaction` gains `pub provenance_portfolio_id: i64` and `pub provenance_portfolio_name: String`.
- `services::transactions::insert(conn, asset_id, create) -> Result<Transaction, WriteError>` keeps its signature and returns the joined name.
- `apply_split_events` and `backup::restore::apply` insert provenance; restore uses the currently inserted portfolio ID.

- [ ] **Step 1: Write migration `0010_transaction_provenance.sql`**

```sql
-- 0010: immutable transaction provenance.
-- Backfill from the owning asset's current portfolio, then lock the column down.
ALTER TABLE transactions ADD COLUMN provenance_portfolio_id BIGINT;

UPDATE transactions t
SET provenance_portfolio_id = a.portfolio_id
FROM assets a
WHERE a.id = t.asset_id;

ALTER TABLE transactions
    ALTER COLUMN provenance_portfolio_id SET NOT NULL;

CREATE INDEX transactions_provenance_portfolio_idx
    ON transactions (provenance_portfolio_id);

ALTER TABLE transactions
    ADD CONSTRAINT transactions_provenance_portfolio_id_fkey
    FOREIGN KEY (provenance_portfolio_id) REFERENCES portfolios(id)
    ON DELETE RESTRICT;
```

- [ ] **Step 2: Add the two fields to `models::Transaction` and update every load query**

```rust
#[derive(Debug, Clone, FromRow, Serialize, Deserialize, ToSchema)]
pub struct Transaction {
    pub id: i64,
    pub asset_id: i64,
    pub r#type: String,
    pub quantity: String,
    pub price: String,
    pub fee: String,
    pub date: DateTime<Utc>,
    pub provenance_portfolio_id: i64,
    pub provenance_portfolio_name: String,
}
```

Do not decode a raw `SELECT * FROM transactions` any more. Every `query_as!(Transaction, ...)`/`query_as::<_, Transaction>` uses this projection, with its existing `WHERE`/`ORDER BY` suffix:

```sql
SELECT t.id, t.asset_id, t.type, t.quantity, t.price, t.fee, t.date,
       t.provenance_portfolio_id, p.name AS provenance_portfolio_name
FROM transactions t
JOIN portfolios p ON p.id = t.provenance_portfolio_id
```

Update the load sites: `src/api_routes/transactions.rs:828`; `src/api_routes/analytics.rs:185,371,416,469,1055`; `src/api_routes/portfolios.rs:164` (the runtime-built `SELECT * FROM transactions ...` in `fetch_assets_for_portfolio`); `src/agent/tools.rs:670,726,763`; `tests/fx_pricing_test.rs:250,318`. Keep the existing ordering and filtering.

- [ ] **Step 3: Update every production insert to derive provenance**

`src/services/transactions.rs::insert`:

```rust
sqlx::query_as!(
    Transaction,
    r#"WITH inserted AS (
           INSERT INTO transactions
               (asset_id, type, quantity, price, fee, date, provenance_portfolio_id)
           SELECT $1, $2, $3, $4, $5, $6, a.portfolio_id
           FROM assets a WHERE a.id = $1
           RETURNING *
       )
       SELECT i.id, i.asset_id, i.type, i.quantity, i.price, i.fee, i.date,
              i.provenance_portfolio_id, p.name AS provenance_portfolio_name
       FROM inserted i
       JOIN portfolios p ON p.id = i.provenance_portfolio_id"#,
    asset_id,
    tx_type.as_str(),
    create.quantity.to_string(),
    create.price.to_string(),
    tx_fee.to_string(),
    create.date
)
.fetch_one(&mut *conn)
.await
.map_err(|_| WriteError::Database)
```

`src/services/currency_service.rs::apply_split_events`:

```rust
let result = sqlx::query!(
    "INSERT INTO transactions
         (asset_id, type, quantity, price, fee, date, provenance_portfolio_id)
     SELECT $1, 'SPLIT', $2, $3, '0', $4, a.portfolio_id
     FROM assets a WHERE a.id = $1
     ON CONFLICT DO NOTHING",
    asset_id,
    numerator.to_string(),
    denominator.to_string(),
    dt
)
.execute(&mut *tx)
.await?;
```

`src/backup/restore.rs::apply` (the per-portfolio `new_portfolio` is already in scope; Task 8 replaces this with the ref map):

```rust
sqlx::query!(
    "INSERT INTO transactions
         (asset_id, type, quantity, price, fee, date, provenance_portfolio_id)
     VALUES ($1, $2, $3, $4, $5, $6, $7)",
    new_asset,
    &t.r#type,
    &t.quantity,
    &t.price,
    fee,
    when,
    new_portfolio
)
.execute(&mut *tx)
.await
.map_err(classify)?;
```

- [ ] **Step 4: Update test fixtures and literals**

Use this pattern for raw test inserts (the scalar subquery keeps the existing asset-id bind):

```sql
INSERT INTO transactions
    (asset_id, type, quantity, price, fee, date, provenance_portfolio_id)
VALUES ($1, 'BUY', '1', '1', '0', '2024-01-01T00:00:00Z',
        (SELECT portfolio_id FROM assets WHERE id = $1))
```

Apply it to every `INSERT INTO transactions` in: `tests/backup_detail_test.rs:128`, `tests/split_sync_endpoint_test.rs:287,310,318`, `tests/decimal_migration_test.rs:36,74`, `tests/backup_test.rs:480`, `tests/foreign_keys_test.rs:214,229`, `tests/access_test.rs:88`, `tests/mcp_mount_test.rs:488`, `tests/common/mod.rs:581,608`, `tests/analytics_test.rs:186,197`, `src/access.rs:378`, and `src/services/currency_service.rs:1996`.

Leave `tests/migration_type_check_test.rs` unchanged: it deliberately applies only `0001` and `0002` and has no `provenance_portfolio_id` column.

Update every `Transaction { ... }` literal with:

```rust
provenance_portfolio_id: 1,
provenance_portfolio_name: "Origin".to_string(),
```

Files: `src/models.rs` test literal, `src/engines/tax_engine.rs::make_tx`, `src/engines/stats_engine.rs` test literals, `tests/tax_report_test.rs::fixture_sell`, `tests/pricing_outage_test.rs` literals.

- [ ] **Step 5: Add the migration/backfill test**

`tests/provenance_migration_test.rs` must prove the shipped SQL, so apply files 0001–0009 manually like `tests/migration_type_check_test.rs`, seed a row, then apply 0010:

```rust
mod test_db;
use sqlx::postgres::PgConnection;
use sqlx::Connection;
use test_db::{database_name, database_url};

const PRE_0010: &[&str] = &[
    include_str!("../migrations/0001_init.sql"),
    include_str!("../migrations/0002_transaction_type_check.sql"),
    include_str!("../migrations/0003_api_token.sql"),
    include_str!("../migrations/0004_agent_staged_batch.sql"),
    include_str!("../migrations/0005_split_index_case_insensitive.sql"),
    include_str!("../migrations/0006_asset_symbol_unique.sql"),
    include_str!("../migrations/0007_asset_identity.sql"),
    include_str!("../migrations/0008_price_tables.sql"),
    include_str!("../migrations/0009_drop_historical_prices.sql"),
];
const MIG_0010: &str = include_str!("../migrations/0010_transaction_provenance.sql");

async fn db_at_0009(tag: &str) -> (String, PgConnection) {
    let base = std::env::var("DATABASE_URL").expect("DATABASE_URL");
    let name = database_name(tag);
    let url = database_url(&base, &name);
    let mut admin = PgConnection::connect(&base).await.unwrap();
    sqlx::raw_sql(&format!("DROP DATABASE IF EXISTS {name}")).execute(&mut admin).await.unwrap();
    sqlx::raw_sql(&format!("CREATE DATABASE {name}")).execute(&mut admin).await.unwrap();
    drop(admin);
    let mut conn = PgConnection::connect(&url).await.unwrap();
    for sql in PRE_0010 { sqlx::raw_sql(sql).execute(&mut conn).await.unwrap(); }
    (name, conn)
}

#[tokio::test]
async fn backfill_uses_the_assets_current_portfolio() {
    let (name, mut conn) = db_at_0009("prov_backfill").await;
    sqlx::raw_sql(
        "INSERT INTO users (issuer, subj, is_active, token_version, created_at)
         VALUES ('iss', 'sub', true, 0, now());
         INSERT INTO portfolios (owner_id, name, currency, base_currency)
         VALUES (1, 'Origin', 'USD', 'USD');
         INSERT INTO assets (portfolio_id, symbol, name, asset_type, currency)
         VALUES (1, 'VTI', 'Vanguard', 'STOCK', 'USD');
         INSERT INTO transactions (asset_id, type, quantity, price, fee, date)
         VALUES (1, 'BUY', '1', '100', '0', '2024-01-01T00:00:00Z');"
    ).execute(&mut conn).await.unwrap();

    sqlx::raw_sql(MIG_0010).execute(&mut conn).await.unwrap();
    let (prov, stored_name): (i64, String) = sqlx::query_as(
        "SELECT t.provenance_portfolio_id, p.name
         FROM transactions t JOIN portfolios p ON p.id = t.provenance_portfolio_id"
    ).fetch_one(&mut conn).await.unwrap();
    assert_eq!((prov, stored_name.as_str()), (1, "Origin"));

    // NOT NULL is enforced after backfill.
    assert!(sqlx::query(
        "INSERT INTO transactions (asset_id, type, quantity, price, fee, date, provenance_portfolio_id)
         VALUES (1, 'BUY', '1', '100', '0', '2024-01-02T00:00:00Z', NULL)"
    ).execute(&mut conn).await.is_err());

    // An unrelated empty portfolio cannot be deleted while it is a provenance target.
    sqlx::raw_sql(
        "INSERT INTO portfolios (owner_id, name, currency, base_currency)
         VALUES (1, 'Referenced', 'USD', 'USD');
         UPDATE transactions SET provenance_portfolio_id = 2;"
    ).execute(&mut conn).await.unwrap();
    let err = sqlx::query("DELETE FROM portfolios WHERE id = 2")
        .execute(&mut conn).await.unwrap_err();
    let code = match &err { sqlx::Error::Database(db) => db.code().map(|c| c.to_string()), _ => None };
    assert_eq!(code.as_deref(), Some("23503"), "{err}");
    conn.close().await.unwrap();
    let _ = name; // db_at_0009 drops IF EXISTS on the next run; each tag is per-test.
}
```

- [ ] **Step 6: Update `check_migrations.sh` and the FK inventory**

In `scripts/check_migrations.sh`, update the header prose to `68 columns` / `52` NOT NULL, add under `# --- transactions`:

```sh
want transactions provenance_portfolio_id bigint
want_notnull transactions provenance_portfolio_id
```

and change the inventory line to `want_column_inventory 10 67` → `want_column_inventory 10 68`.

In `tests/foreign_keys_test.rs`, append to `expected` after `transactions_asset_id_fkey`:

```rust
(
    "transactions_provenance_portfolio_id_fkey",
    "FOREIGN KEY (provenance_portfolio_id) REFERENCES portfolios(id) ON DELETE RESTRICT",
    "portfolios",
    "r",
),
```

Rename the test to `the_schema_has_exactly_nine_foreign_keys_two_cascades_and_one_restrict` and update its doc comment to say the ninth is the immediate `RESTRICT` guard against deleting a referenced provenance portfolio.

- [ ] **Step 7: Run the focused tests and refresh `.sqlx`**

```bash
cd /home/coder/wt-portfolio-prism-move-assets/backend_rust
nix-shell -p postgresql_18 --run 'bash scripts/dev-db.sh'
export DATABASE_URL=postgres://postgres@127.0.0.1:55432/prism
cargo test --test provenance_migration_test --test foreign_keys_test
cargo test --lib
cargo sqlx prepare -- --all-targets
bash scripts/check_migrations.sh
```

Expected: all migration/FK tests pass, `check_migrations.sh` prints the 68-column/10-table inventory and exits 0, and `.sqlx/` contains the refreshed query cache.

- [ ] **Step 8: Commit**

```bash
git add backend_rust/migrations/0010_transaction_provenance.sql \
  backend_rust/tests/provenance_migration_test.rs \
  backend_rust/src backend_rust/tests backend_rust/scripts/check_migrations.sh .sqlx
git commit -m "feat(provenance): add immutable transaction provenance"
```

---

### Task 2: Backend provenance payloads, CSV columns, and portfolio base currency

**Spec:** §6.2, §9, §14 item 6.

**Files:**
- Modify: `backend_rust/src/schemas.rs`
- Modify: `backend_rust/src/engines/tax_engine.rs`
- Modify: `backend_rust/src/api_routes/{portfolios,transactions,analytics}.rs`
- Modify: `backend_rust/src/report_csv.rs`
- Modify: `backend_rust/src/openapi.rs`, `docs/openapi/openapi.json`, `frontend/src/types/api.d.ts` (generated)
- Test: `backend_rust/tests/provenance_display_test.rs`
- Modify tests: `backend_rust/src/schemas.rs` unit tests, `backend_rust/tests/{tax_report_test.rs,sell_pnl_test.rs,report_csv_test.rs,portfolios_test.rs}`

**Interfaces:**
- Response fields: `TransactionOut` adds `provenance_portfolio_id: i64`, `provenance_portfolio_name: String`; `TaxLot`/`LotMatch` add `buy_provenance_portfolio_id: i64`, `buy_provenance_portfolio_name: String`; `SellBreakdown`/`SellPnlResponse` add `sell_provenance_portfolio_id: i64`, `sell_provenance_portfolio_name: String`; `ReportRow` adds the four `Option` fields; `PortfolioOut` adds `base_currency: String`.
- `report_csv::CSV_COLUMNS` grows to 53 columns: `sell_provenance_portfolio_id`/`sell_provenance_portfolio_name` after `sell_date`, and `buy_provenance_portfolio_id`/`buy_provenance_portfolio_name` after `buy_date`.

- [ ] **Step 1: Add fields and update constructors in `schemas.rs`**

```rust
// TransactionOut
pub provenance_portfolio_id: i64,
pub provenance_portfolio_name: String,

// TaxLot and LotMatch
pub buy_provenance_portfolio_id: i64,
pub buy_provenance_portfolio_name: String,

// SellBreakdown and SellPnlResponse
pub sell_provenance_portfolio_id: i64,
pub sell_provenance_portfolio_name: String,

// ReportRow (all four are Option because a row may have only one side)
pub sell_provenance_portfolio_id: Option<i64>,
pub sell_provenance_portfolio_name: Option<String>,
pub buy_provenance_portfolio_id: Option<i64>,
pub buy_provenance_portfolio_name: Option<String>,

// PortfolioOut
pub base_currency: String,
```

`ReportRow::of` initializes the four new fields to `None`. `sold_lot` sets sell fields from `breakdown` and buy fields from `matched`. `unmatched` sets only the sell fields from `breakdown`. `open_lot` sets only the buy fields from `lot`. Never look up provenance from `asset.portfolio_id` here.

Set `base_currency: p.base_currency` in all four `PortfolioOut` constructors in `api_routes/portfolios.rs` (`create_portfolio`, `list_portfolios`, `get_portfolio`, `update_portfolio`), and in the `schemas.rs` unit fixture.

- [ ] **Step 2: Propagate through the tax engine**

`InternalLot` gains `provenance_portfolio_id: i64` and `provenance_portfolio_name: String`. In `replay`:

```rust
// BUY branch
buy_lots.push(InternalLot {
    source_tx_id: tx.id,
    date: tx.date,
    price: tx_price * tx_rate,
    qty: tx_qty,
    original_qty: tx_qty,
    unit_cost: unit_cost_base,
    provenance_portfolio_id: tx.provenance_portfolio_id,
    provenance_portfolio_name: tx.provenance_portfolio_name.clone(),
});

// Match/LotMatch branch
buy_provenance_portfolio_id: lot.provenance_portfolio_id,
buy_provenance_portfolio_name: lot.provenance_portfolio_name.clone(),

// SellBreakdown branch
sell_provenance_portfolio_id: tx.provenance_portfolio_id,
sell_provenance_portfolio_name: tx.provenance_portfolio_name.clone(),
```

In `calculate_lots` set `TaxLot.buy_provenance_portfolio_id` / `name` from the lot; in `replay_at` set `DatedLot`'s same fields from the lot. Update every literal fixture in `tax_engine.rs` tests and `tests/tax_report_test.rs`.

- [ ] **Step 3: Populate every `TransactionOut` and `SellPnlResponse`**

In `api_routes/portfolios.rs::fetch_assets_for_portfolio` and `api_routes/transactions.rs::{create_transaction,list_portfolio_transactions}`, copy `tx.provenance_portfolio_id` and `tx.provenance_portfolio_name` into `TransactionOut`. In `api_routes/analytics.rs::get_transaction_sell_pnl`, set the two sell fields from `breakdown` (or `tx` if the engine response is unavailable at the response site). `SellPnlResponse.matches` already carry buy provenance from `LotMatch`.

- [ ] **Step 4: Extend `report_csv.rs`**

Change the array type and insert the four columns at the positions stated in **Interfaces**. In `render_row`, after the sell date:

```rust
row.sell_provenance_portfolio_id.map(|v| v.to_string()).unwrap_or_default(),
row.sell_provenance_portfolio_name.as_deref().map(text_cell).unwrap_or_default(),
```

and after the buy date the analogous `buy_provenance_*` pair. Empty cells are the `None` case per §6.2.

- [ ] **Step 5: Write `tests/provenance_display_test.rs`**

Seed two portfolios and an asset in portfolio 2, then insert a BUY/SELL pair with `provenance_portfolio_id = portfolio 1` directly (the FK allows a different portfolio; Task 4 creates this state through moves). Assert:

```rust
let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();
let tx_body: Vec<Value> = client.get(format!("/api/portfolios/{p2}/transactions"))
    .dispatch().await.into_json().await.unwrap();
assert_eq!(tx_body[0]["provenance_portfolio_id"], json!(p1));
assert_eq!(tx_body[0]["provenance_portfolio_name"], json!("Origin"));

let pnl: Value = client.get(format!("/api/transactions/{sell}/pnl"))
    .dispatch().await.into_json().await.unwrap();
assert_eq!(pnl["sell_provenance_portfolio_id"], json!(p1));
assert_eq!(pnl["matches"][0]["buy_provenance_portfolio_id"], json!(p1));

// Rename the origin portfolio and confirm the next read uses the new name.
sqlx::query("UPDATE portfolios SET name = 'Renamed' WHERE id = $1")
    .bind(p1).execute(&pool).await.unwrap();
let report: Value = client.get(format!(
    "/api/portfolios/{p2}/tax-summary?from=2024-01-01&to=2024-12-31&kinds=SOLD_LOT,UNMATCHED"
)).dispatch().await.into_json().await.unwrap();
assert_eq!(report["rows"][0]["buy_provenance_portfolio_name"], json!("Renamed"));
assert!(report["rows"][0]["sell_provenance_portfolio_name"].is_string());
```

Also fetch `?format=csv` and assert the header has `sell_provenance_portfolio_id`, `sell_provenance_portfolio_name`, `buy_provenance_portfolio_id`, `buy_provenance_portfolio_name`, and the row contains `p1` and `Renamed`. Include a `TransactionOut`/unmatched-row case where the absent side is `null` in JSON and empty in CSV. Cover tax-lot (`OPEN_LOT` or legacy summary `tax_lots`) and lot-match fields in the same test or sibling tests.

- [ ] **Step 6: Update existing fixtures and regenerate OpenAPI/types**

Update `src/schemas.rs` unit tests, `tests/tax_report_test.rs`, `tests/sell_pnl_test.rs`, and `tests/report_csv_test.rs` for the new fields/header. Then:

```bash
cd /home/coder/wt-portfolio-prism-move-assets/backend_rust
cargo run --bin backend_rust -- --print-openapi > ../docs/openapi/openapi.json
cd ../frontend
npm run generate-types
```

- [ ] **Step 7: Run focused tests and commit**

```bash
cd /home/coder/wt-portfolio-prism-move-assets/backend_rust
cargo test --test provenance_display_test --test report_csv_test --test tax_report_test --test sell_pnl_test --test portfolios_test
git add src docs/openapi/openapi.json ../frontend/src/types/api.d.ts tests
git commit -m "feat(provenance): show provenance in payloads and CSV"
```

---

### Task 3: Frontend provenance display and base-currency contract

**Spec:** §6.2, §9, §14 item 6/10.

**Files:**
- Modify: `frontend/src/types.ts`
- Modify: `frontend/src/utils/decimal.ts`
- Modify: `frontend/src/components/TransactionLedger.tsx`
- Modify: `frontend/src/components/ReportControls.tsx`
- Modify: frontend test fixtures/mocks (`frontend/src/test/**`)
- Test: `frontend/src/test/components/TransactionLedger.test.tsx`, `ReportControls.test.tsx`, `utils/decimal.test.ts`

**Interfaces:**
- `Portfolio` gains required `base_currency: string`.
- `Transaction`, `TaxLot`, `LotMatch`, `SellPnlBreakdown`, `ReportRow` gain the same provenance fields as the backend; `ReportRow` buy/sell fields are `number | null` / `string | null`.
- `utils/decimal.ts` normalizers copy the new fields; `normalizeTransactionList`, `normalizeTaxSummary`, `normalizeSellPnl` must not drop them.

- [ ] **Step 1: Update TypeScript contracts and normalizers**

Add `base_currency: string` to `Portfolio`. Add provenance fields to `Transaction`, `TaxLot`, `LotMatch`, `SellPnlBreakdown`, and `ReportRow` exactly matching the backend names. In `decimal.ts`:

```ts
// normalizeTransactionList
provenance_portfolio_id: num(r, 'provenance_portfolio_id'),
provenance_portfolio_name: str(r, 'provenance_portfolio_name'),

// normalizeTaxSummary tax_lots
buy_provenance_portfolio_id: num(lr, 'buy_provenance_portfolio_id'),
buy_provenance_portfolio_name: str(lr, 'buy_provenance_portfolio_name'),

// normalizeSellPnl
sell_provenance_portfolio_id: num(r, 'sell_provenance_portfolio_id'),
sell_provenance_portfolio_name: str(r, 'sell_provenance_portfolio_name'),
// each match
buy_provenance_portfolio_id: num(mr, 'buy_provenance_portfolio_id'),
buy_provenance_portfolio_name: str(mr, 'buy_provenance_portfolio_name'),
```

Update every test fixture/mock `Portfolio` object with `base_currency: 'USD'` (or the fixture's currency) and every mocked `Transaction`/`TaxLot`/`LotMatch`/`SellPnlBreakdown`/`ReportRow` with the new fields. Use `rg -n "interface Portfolio|: Portfolio|ReportRow|LotMatch|SellPnlBreakdown" frontend/src/test` to find them; `npm run typecheck` is the completeness check.

- [ ] **Step 2: Render provenance in the ledger and tax report**

In `TransactionLedger.tsx`, add an `Origin` header and cell after `Asset Symbol` (or before `Action`): show `${tx.provenance_portfolio_name} (#${tx.provenance_portfolio_id})`. In `ReportControls.tsx::TaxReportTable`, add `Sell portfolio` and `Buy portfolio` columns; render `—` when the corresponding ID/name is `null`, otherwise `${name} (#${id})`. Do not recompute provenance from the asset or portfolio context.

- [ ] **Step 3: Add frontend tests**

In `TransactionLedger.test.tsx`, assert a transaction with `provenance_portfolio_name: 'Origin', provenance_portfolio_id: 7` renders `Origin (#7)`. In `ReportControls.test.tsx`, assert a `SOLD_LOT` row renders both buy and sell provenance and an `UNMATCHED` row renders `—` for the missing buy side. In `decimal.test.ts`, assert the normalizers preserve all new fields; include a `Portfolio` fixture with `base_currency` differing from `currency` (for example `currency: 'USD', base_currency: 'EUR'`) to pin the restored-portfolio case.

- [ ] **Step 4: Run frontend checks and commit**

```bash
cd /home/coder/wt-portfolio-prism-move-assets/frontend
npm run typecheck
npm test -- TransactionLedger ReportControls decimal
npm run lint
git add src
git commit -m "feat(provenance): display portfolio origin in ledger and reports"
```

---

### Task 4: Move/merge service core

**Spec:** §4, §5, §7.2, §8, §14 items 1–4, 11, 12.

**Files:**
- Create: `backend_rust/src/services/move_assets.rs`
- Modify: `backend_rust/src/services/mod.rs`
- Modify: `backend_rust/src/schemas.rs` (move DTOs)
- Test: `backend_rust/tests/move_assets_service_test.rs`

**Interfaces:**
- `schemas::{CollisionSurvivor, MoveAssetRequest, MoveAssetResponse}`:
  - `CollisionSurvivor` serde lowercase `"destination"`/`"source"`, default destination.
  - `MoveAssetRequest { destination_portfolio_id: i64, collision_survivor: Option<CollisionSurvivor> }`.
  - `MoveAssetResponse { source_portfolio_id, destination_portfolio_id, surviving_asset_id, merged, transactions_reassigned, duplicate_splits_removed }` all IDs/counts `i64`, `merged: bool`.
- `services::move_assets::move_asset(pool: &DbPool, user_id: i64, source_portfolio_id: i64, asset_id: i64, request: &MoveAssetRequest) -> Result<MoveAssetResponse, MoveError>`.
- `MoveError { NotFound, SamePortfolio, AmbiguousIdentity(String), SplitConflict(String), ConcurrentChange(String), Retryable, Database }`.

- [ ] **Step 1: Add DTOs and the service error enum**

Add to `schemas.rs` with `ToSchema` derives so Task 5 can register them:

```rust
#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum CollisionSurvivor { Destination, Source }

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MoveAssetRequest {
    pub destination_portfolio_id: i64,
    #[serde(default)]
    pub collision_survivor: Option<CollisionSurvivor>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MoveAssetResponse {
    pub source_portfolio_id: i64,
    pub destination_portfolio_id: i64,
    pub surviving_asset_id: i64,
    pub merged: bool,
    pub transactions_reassigned: i64,
    pub duplicate_splits_removed: i64,
}
```

Create `services/move_assets.rs` and register `pub mod move_assets;` in `services/mod.rs`. Default `request.collision_survivor` to `CollisionSurvivor::Destination`, and ignore it when no collision exists. Implement `MoveError` and:

```rust
fn map_db_error(e: sqlx::Error) -> MoveError {
    match crate::backup::export::classify(e) {
        crate::backup::export::DbFailure::Lock => MoveError::Retryable,
        _ => MoveError::Database,
    }
}
```

- [ ] **Step 2: Implement the transaction, locks, and post-lock revalidation**

Start `let mut tx = pool.begin().await.map_err(map_db_error)?;`. Before opening, return `SamePortfolio` when source == destination. Then lock portfolios in ascending ID order:

```rust
let portfolio_rows = sqlx::query!(
    "SELECT id, owner_id FROM portfolios
     WHERE id = ANY($1) ORDER BY id FOR UPDATE",
    &[source_portfolio_id, destination_portfolio_id][..]
).fetch_all(&mut *tx).await.map_err(map_db_error)?;
```

Require both rows present, `owner_id == Some(user_id)`, and both distinct; otherwise return `ConcurrentChange` (the route has already authorized, so disappearance after auth is a concurrent change). Lock every asset in ascending ID order:

```rust
let locked_assets = sqlx::query_as::<_, Asset>(
    "SELECT id, portfolio_id, symbol, name, asset_type, sector, currency, isin, exchange
     FROM assets WHERE portfolio_id = ANY($1) ORDER BY id FOR UPDATE"
).bind(&[source_portfolio_id, destination_portfolio_id][..])
  .fetch_all(&mut *tx).await.map_err(map_db_error)?;
```

Find the source asset (`id == asset_id && portfolio_id == source_portfolio_id`); missing/wrong portfolio => `ConcurrentChange`. Load all asset identity rows inside `tx`:

```sql
SELECT asset_id, provider_symbol
FROM asset_pricing_identity
WHERE asset_id = ANY($1)
ORDER BY asset_id, provider
```

Build `effective_provider_symbol` for each asset: the first resolved row for the asset, else `asset.symbol.clone()`. A query failure is `Database`/`Retryable` — never fall back to labels on error.

- [ ] **Step 3: Implement collision rules as pure helpers**

Normalize symbols/ISINs with `to_ascii_uppercase()` and currencies with `trim().to_ascii_uppercase()`. Call `normalize_venue` on the source and every destination asset before candidate matching; any unknown stored non-null venue refuses with `409`. Implement and unit-test these in `move_assets.rs` (tests in the same module):

```rust
fn normalize_venue(exchange: Option<&str>) -> Result<Option<String>, MoveError> {
    match exchange {
        None => Ok(None),
        Some(raw) => crate::services::identity::normalise_mic(raw)
            .map_err(|_| MoveError::AmbiguousIdentity("stored venue is not a known MIC".into())),
    }
}

fn is_candidate(src_symbol: &str, src_isin: Option<&str>, src_venue: Option<&str>,
                dst: &Asset) -> Result<bool, MoveError> {
    let dst_venue = normalize_venue(dst.exchange.as_deref())?;
    let symbol_match = src_symbol.eq_ignore_ascii_case(&dst.symbol);
    let isin_match = src_isin.is_some_and(|s| s.eq_ignore_ascii_case(dst.isin.as_deref().unwrap_or("")));
    let venues_incompatible = src_venue.is_some() && dst_venue.is_some() && src_venue != dst_venue.as_deref();
    Ok(symbol_match || (isin_match && !venues_incompatible))
}
```

For the single candidate, enforce: venue equality including both absent; if either ISIN exists they are equal and the other must exist (otherwise `AmbiguousIdentity("...ISIN...")`); if both ISINs absent symbols must match; normalized `trim().to_ascii_uppercase()` currency equality (`AmbiguousIdentity`/currency conflict); effective provider symbol equality (`AmbiguousIdentity`). If more than one candidate, return `AmbiguousIdentity("more than one destination asset matches")`. For a no-candidate move, ignore `collision_survivor` and use the source asset as survivor.

- [ ] **Step 4: Implement duplicate-split resolution and the merge/reparent mutation**

Query both assets' split rows with the index predicate:

```sql
SELECT asset_id, id, quantity, price, fee, date
FROM transactions
WHERE asset_id = ANY($1) AND upper(btrim(type)) = 'SPLIT'
ORDER BY asset_id, id
```

For each UTC day (`date.date_naive()`), compare the two assets' rows when both exist:

- Same `DateTime<Utc>`, equal numeric `Decimal` quantity/price/fee → record the losing asset's row ID for deletion; keep the survivor's row.
- Any difference (timestamp, numeric ratio, fee) → `SplitConflict` and roll back.
- One side only → keep it and reassign it with the other transactions.

Delete duplicate losing split rows before moving transactions:

```sql
DELETE FROM transactions WHERE id = ANY($1)
```

On a merge, delete both split-sync rows before deleting the losing asset:

```sql
DELETE FROM split_sync WHERE asset_id = ANY($1)
```

Then reassign all remaining losing transactions:

```sql
UPDATE transactions SET asset_id = $1 WHERE asset_id = $2
```

`rows_affected()` is `transactions_reassigned`. Delete the losing asset (`DELETE FROM assets WHERE id = $1`). For source-survivor, only after the destination collision row is deleted run:

```sql
UPDATE assets SET portfolio_id = $1 WHERE id = $2
```

For a simple reparent run that same update without deleting any asset/split-sync state. `merged` is `false` for reparent and `true` for collision merge; `surviving_asset_id` is the survivor's ID. Commit once; every error path returns before commit so `tx` rolls back.

- [ ] **Step 5: Write service tests**

Create `tests/move_assets_service_test.rs` using `common::{db_with_user, seed_asset, seed_asset_currency, seed_portfolio, seed_split_sync, seed_transaction, seed_transaction_at}` plus raw SQL for identity/prices. Write these tests:

```rust
mod common;
use backend_rust::db::DbPool;
use backend_rust::engines::tax_engine::TaxLotEngine;
use backend_rust::models::Transaction;
use backend_rust::schemas::{CollisionSurvivor, MoveAssetRequest};
use backend_rust::services::move_assets::{move_asset, MoveError};
use common::{db_with_user, offline_pricing_service, seed_asset, seed_asset_currency,
             seed_portfolio, seed_split_sync, seed_transaction, seed_transaction_at};

fn req(destination_portfolio_id: i64, collision_survivor: Option<CollisionSurvivor>) -> MoveAssetRequest {
    MoveAssetRequest { destination_portfolio_id, collision_survivor }
}
async fn portfolio_of(pool: &DbPool, asset_id: i64) -> i64 {
    sqlx::query_scalar("SELECT portfolio_id FROM assets WHERE id = $1")
        .bind(asset_id).fetch_one(pool).await.unwrap()
}
async fn counts(pool: &DbPool) -> (i64, i64, i64) {
    let assets = sqlx::query_scalar("SELECT COUNT(*) FROM assets").fetch_one(pool).await.unwrap();
    let txs = sqlx::query_scalar("SELECT COUNT(*) FROM transactions").fetch_one(pool).await.unwrap();
    let sync = sqlx::query_scalar("SELECT COUNT(*) FROM split_sync").fetch_one(pool).await.unwrap();
    (assets, txs, sync)
}

#[tokio::test]
async fn a_simple_reparent_preserves_asset_transactions_and_state() {
    let (pool, user) = db_with_user("move_reparent").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let aid = seed_asset(&pool, p1, "VTI", "Vanguard").await;
    let tx = seed_transaction(&pool, aid, "BUY", 10.0, 100.0, 0.0).await;
    seed_split_sync(&pool, aid).await;
    let before: (i64, i64, String) = sqlx::query_as(
        "SELECT id, provenance_portfolio_id, type FROM transactions WHERE id = $1"
    ).bind(tx).fetch_one(&pool).await.unwrap();
    let out = move_asset(&pool, user, p1, aid, &req(p2, None)).await.unwrap();
    assert!(!out.merged);
    assert_eq!(out.surviving_asset_id, aid);
    assert_eq!(out.transactions_reassigned, 0);
    assert_eq!(portfolio_of(&pool, aid).await, p2);
    let after: (i64, i64, String) = sqlx::query_as(
        "SELECT id, provenance_portfolio_id, type FROM transactions WHERE id = $1"
    ).bind(tx).fetch_one(&pool).await.unwrap();
    assert_eq!(after, before);
    let sync: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM split_sync WHERE asset_id = $1")
        .bind(aid).fetch_one(&pool).await.unwrap();
    assert_eq!(sync, 1, "simple reparent keeps the throttle row");
}

#[tokio::test]
async fn destination_and_source_survivor_merges_remove_the_losing_asset_and_preserve_provenance() {
    for survivor_source in [false, true] {
        let (pool, user) = db_with_user(if survivor_source { "move_src_survivor" } else { "move_dst_survivor" }).await;
        let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
        let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
        let src = seed_asset(&pool, p1, "VTI", "Vanguard").await;
        let dst = seed_asset(&pool, p2, "VTI", "Vanguard").await;
        let src_tx = seed_transaction(&pool, src, "BUY", 10.0, 100.0, 0.0).await;
        let _dst_tx = seed_transaction(&pool, dst, "BUY", 5.0, 120.0, 0.0).await;
        seed_split_sync(&pool, src).await;
        seed_split_sync(&pool, dst).await;
        let request = req(p2, survivor_source.then_some(CollisionSurvivor::Source));
        let out = move_asset(&pool, user, p1, src, &request).await.unwrap();
        let (survivor, loser) = if survivor_source { (src, dst) } else { (dst, src) };
        assert!(out.merged);
        assert_eq!(out.surviving_asset_id, survivor);
        assert_eq!(out.transactions_reassigned, 1);
        assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM assets WHERE id = $1")
            .bind(loser).fetch_one(&pool).await.unwrap(), 0);
        assert_eq!(portfolio_of(&pool, survivor).await, p2);
        let (asset_id, prov): (i64, i64) = sqlx::query_as(
            "SELECT asset_id, provenance_portfolio_id FROM transactions WHERE id = $1"
        ).bind(src_tx).fetch_one(&pool).await.unwrap();
        assert_eq!((asset_id, prov), (survivor, p1));
        let sync: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM split_sync WHERE asset_id = ANY($1)")
            .bind(&[src, dst][..]).fetch_one(&pool).await.unwrap();
        assert_eq!(sync, 0, "a merge deletes both split-sync rows");
    }
}

#[tokio::test]
async fn identical_splits_collapse_and_non_identical_splits_roll_back() {
    let (pool, user) = db_with_user("move_split_dup").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset(&pool, p1, "VTI", "Vanguard").await;
    let dst = seed_asset(&pool, p2, "VTI", "Vanguard").await;
    let loser_split = seed_transaction_at(&pool, src, "SPLIT", 2.0, 1.0, 0.0, "2024-06-01T00:00:00Z").await;
    let winner_split = seed_transaction_at(&pool, dst, "SPLIT", 2.0, 1.0, 0.0, "2024-06-01T00:00:00Z").await;
    let out = move_asset(&pool, user, p1, src, &req(p2, None)).await.unwrap();
    assert_eq!(out.duplicate_splits_removed, 1);
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM transactions WHERE id = $1")
        .bind(loser_split).fetch_one(&pool).await.unwrap(), 0);
    let kept: (i64, i64) = sqlx::query_as(
        "SELECT id, provenance_portfolio_id FROM transactions WHERE id = $1"
    ).bind(winner_split).fetch_one(&pool).await.unwrap();
    assert_eq!(kept, (winner_split, p2));

    let (pool, user) = db_with_user("move_split_conflict").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset(&pool, p1, "VTI", "Vanguard").await;
    let dst = seed_asset(&pool, p2, "VTI", "Vanguard").await;
    seed_transaction_at(&pool, src, "SPLIT", 2.0, 1.0, 0.0, "2024-06-01T00:00:00Z").await;
    seed_transaction_at(&pool, dst, "SPLIT", 3.0, 1.0, 0.0, "2024-06-01T00:00:00Z").await;
    let before = counts(&pool).await;
    let err = move_asset(&pool, user, p1, src, &req(p2, None)).await.unwrap_err();
    assert!(matches!(err, MoveError::SplitConflict(_)));
    assert_eq!(counts(&pool).await, before);
    assert_eq!((portfolio_of(&pool, src).await, portfolio_of(&pool, dst).await), (p1, p2));
}

#[tokio::test]
async fn currency_provider_venue_and_multiple_candidate_conflicts_refuse_without_changes() {
    let (pool, user) = db_with_user("move_identity_conflict").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset(&pool, p1, "VTI", "Vanguard").await;
    let dst = seed_asset_currency(&pool, p2, "VTI", "Vanguard", "EUR").await;
    let before = counts(&pool).await;
    assert!(matches!(move_asset(&pool, user, p1, src, &req(p2, None)).await.unwrap_err(), MoveError::AmbiguousIdentity(_)));
    assert_eq!(counts(&pool).await, before);

    sqlx::query("UPDATE assets SET currency = 'USD', exchange = 'ZZZZ' WHERE id = $1")
        .bind(dst).execute(&pool).await.unwrap();
    assert!(matches!(move_asset(&pool, user, p1, src, &req(p2, None)).await.unwrap_err(), MoveError::AmbiguousIdentity(_)));
}

#[tokio::test]
async fn merge_pools_lots_so_a_destination_sell_rematches_a_losing_buy() {
    let (pool, user) = db_with_user("move_merge_pnl").await;
    let p1 = seed_portfolio(&pool, user, "Source", "USD").await;
    let p2 = seed_portfolio(&pool, user, "Destination", "USD").await;
    let src = seed_asset(&pool, p1, "VTI", "Vanguard").await;
    let dst = seed_asset(&pool, p2, "VTI", "Vanguard").await;
    let _src_buy = seed_transaction_at(&pool, src, "BUY", 10.0, 10.0, 0.0, "2023-12-01T00:00:00Z").await;
    let _src_sell = seed_transaction_at(&pool, src, "SELL", 5.0, 30.0, 0.0, "2024-06-01T00:00:00Z").await;
    let _dst_buy = seed_transaction_at(&pool, dst, "BUY", 10.0, 20.0, 0.0, "2024-01-01T00:00:00Z").await;
    let dst_sell = seed_transaction_at(&pool, dst, "SELL", 5.0, 30.0, 0.0, "2024-06-01T00:00:00Z").await;
    let svc = offline_pricing_service();
    let txs_before: Vec<Transaction> = sqlx::query_as(
        "SELECT t.id, t.asset_id, t.type, t.quantity, t.price, t.fee, t.date, t.provenance_portfolio_id, p.name AS provenance_portfolio_name FROM transactions t JOIN portfolios p ON p.id = t.provenance_portfolio_id WHERE t.asset_id = $1 ORDER BY t.date, t.id"
    ).bind(dst).fetch_all(&pool).await.unwrap();
    let before = TaxLotEngine::sell_breakdown(dst_sell, &txs_before, "USD", "USD", &svc, "FIFO", 30, &pool).await.unwrap().unwrap();
    move_asset(&pool, user, p1, src, &req(p2, None)).await.unwrap();
    let txs_after: Vec<Transaction> = sqlx::query_as(
        "SELECT t.id, t.asset_id, t.type, t.quantity, t.price, t.fee, t.date, t.provenance_portfolio_id, p.name AS provenance_portfolio_name FROM transactions t JOIN portfolios p ON p.id = t.provenance_portfolio_id WHERE t.asset_id = $1 ORDER BY t.date, t.id"
    ).bind(dst).fetch_all(&pool).await.unwrap();
    let after = TaxLotEngine::sell_breakdown(dst_sell, &txs_after, "USD", "USD", &svc, "FIFO", 30, &pool).await.unwrap().unwrap();
    assert_eq!(before.matches[0].buy_transaction_id, _dst_buy);
    assert_eq!(after.matches[0].buy_transaction_id, _src_buy);
    assert_ne!(before.realized_pnl, after.realized_pnl);
}
```

Add pure unit tests in `move_assets.rs` for the candidate matrix (same symbol, same ISIN with matching/missing/different venues, symbols differ with same ISIN, both ISIN absent, one ISIN absent) and for split duplicate numeric comparison (`"100"` equals `"100.0"`).

- [ ] **Step 6: Run tests and commit**

```bash
cd /home/coder/wt-portfolio-prism-move-assets/backend_rust
cargo test --test move_assets_service_test
cargo test --lib move_assets
git add src/services/move_assets.rs src/services/mod.rs src/schemas.rs tests/move_assets_service_test.rs
git commit -m "feat(move): implement atomic asset move and merge service"
```

---

### Task 5: Move HTTP route, ApiError responder, OpenAPI, and route inventory

**Spec:** §7.1, §7.2, §8, §14 items 8, 10, 11.

**Files:**
- Modify: `backend_rust/src/api_routes/portfolios.rs`
- Modify: `backend_rust/src/lib.rs`
- Modify: `backend_rust/src/openapi.rs`
- Modify: `backend_rust/tests/route_coverage_test.rs`
- Test: `backend_rust/tests/move_assets_route_test.rs`
- Regenerate: `docs/openapi/openapi.json`, `frontend/src/types/api.d.ts`

**Interfaces:**
- `POST /api/portfolios/<source_portfolio_id>/assets/<asset_id>/move` with body `MoveAssetRequest`, success `200 MoveAssetResponse`.
- `ApiFailure` private-field `Responder` with `status`, optional `retry_after`, `Json<ApiError>`; used by move now and delete in Task 6.
- Error status/code mapping: `NotFound` → `404 not_found`; `SamePortfolio` → `400 same_portfolio`; `AmbiguousIdentity` → `409 ambiguous_identity`; `SplitConflict` → `409 split_conflict`; `ConcurrentChange` → `409 concurrent_change`; `Retryable` → `503 service_unavailable` + `Retry-After: 2`; `Database` → `500 internal_error`; malformed JSON/body → `422 invalid_body`; unknown/invalid `collision_survivor` value → `422 invalid_collision_survivor`.

- [ ] **Step 1: Add the `ApiFailure` responder**

In `api_routes/portfolios.rs` (or a small shared module in that file), implement:

```rust
pub struct ApiFailure {
    status: Status,
    retry_after: bool,
    body: Json<ApiError>,
}

impl ApiFailure {
    pub fn new(status: Status, code: &'static str, detail: impl Into<String>, transactions: Option<i64>) -> Self {
        Self { status, retry_after: false, body: Json(ApiError { error: code, detail: detail.into(), transactions }) }
    }
    pub fn not_found(detail: impl Into<String>) -> Self { Self::new(Status::NotFound, "not_found", detail, None) }
    pub fn conflict(code: &'static str, detail: impl Into<String>) -> Self { Self::new(Status::Conflict, code, detail, None) }
    pub fn unprocessable(code: &'static str, detail: impl Into<String>) -> Self { Self::new(Status::UnprocessableEntity, code, detail, None) }
    pub fn service_unavailable() -> Self {
        Self { status: Status::ServiceUnavailable, retry_after: true,
               body: Json(ApiError { error: "service_unavailable", detail: "the move hit a retryable database condition; try again".into(), transactions: None }) }
    }
    pub fn internal(detail: impl Into<String>) -> Self { Self::new(Status::InternalServerError, "internal_error", detail, None) }
    pub fn from_status(status: Status) -> Self {
        match status {
            Status::NotFound => Self::not_found("resource not found"),
            Status::Unauthorized => Self::new(status, "unauthorized", "authentication required", None),
            Status::Forbidden => Self::new(status, "forbidden", "access denied", None),
            Status::BadRequest => Self::new(status, "bad_request", "bad request", None),
            Status::Conflict => Self::new(status, "conflict", "conflict", None),
            Status::ServiceUnavailable => Self::service_unavailable(),
            _ => Self::internal("database failure"),
        }
    }
    pub fn from_move_error(err: crate::services::move_assets::MoveError) -> Self {
        use crate::services::move_assets::MoveError;
        match err {
            MoveError::NotFound => Self::not_found("source or destination not found"),
            MoveError::SamePortfolio => Self::new(Status::BadRequest, "same_portfolio", "source and destination are the same portfolio", None),
            MoveError::AmbiguousIdentity(detail) => Self::conflict("ambiguous_identity", detail),
            MoveError::SplitConflict(detail) => Self::conflict("split_conflict", detail),
            MoveError::ConcurrentChange(detail) => Self::conflict("concurrent_change", detail),
            MoveError::Retryable => Self::service_unavailable(),
            MoveError::Database => Self::internal("database failure; nothing changed"),
        }
    }
}

impl<'r> rocket::response::Responder<'r, 'static> for ApiFailure {
    fn respond_to(self, req: &'r rocket::Request<'_>) -> rocket::response::Result<'static> {
        let mut res = self.body.respond_to(req)?;
        res.set_status(self.status);
        if self.retry_after {
            res.adjoin_header(rocket::http::Header::new("Retry-After", "2"));
        }
        Ok(res)
    }
}
```

Follow the `BackupError` pattern: private fields, one `Responder` impl; do not use a `(Status, Json<ApiError>)` tuple for 503.

- [ ] **Step 2: Add the move handler**

```rust
#[utoipa::path(
    post,
    path = "/api/portfolios/<source_portfolio_id>/assets/<asset_id>/move",
    request_body = crate::schemas::MoveAssetRequest,
    responses(
        (status = 200, description = "Asset moved", body = crate::schemas::MoveAssetResponse),
        (status = 400, description = "Same portfolio", body = ApiError),
        (status = 404, description = "Source or destination not found", body = ApiError),
        (status = 409, description = "Identity or split conflict / concurrent change", body = ApiError),
        (status = 422, description = "Invalid body or collision_survivor", body = ApiError),
        (status = 503, description = "Retryable database contention", body = ApiError),
        (status = 500, description = "Database failure", body = ApiError)
    )
)]
#[post("/<source_portfolio_id>/assets/<asset_id>/move", data = "<body>")]
pub async fn move_asset(
    user: AuthedUser,
    source_portfolio_id: i64,
    asset_id: i64,
    pool: &State<DbPool>,
    body: rocket::data::Data<'_>,
) -> Result<Json<crate::schemas::MoveAssetResponse>, ApiFailure> {
    let raw = body.open(16.kibibytes()).into_bytes().await
        .map_err(|_| ApiFailure::unprocessable("invalid_body", "the body could not be read"))?;
    if !raw.is_complete() {
        return Err(ApiFailure::unprocessable("invalid_body", "the move body is too large"));
    }
    let value: serde_json::Value = serde_json::from_slice(&raw.value)
        .map_err(|_| ApiFailure::unprocessable("invalid_body", "the body is not valid JSON"))?;
    if let Some(cs) = value.get("collision_survivor") {
        if !cs.is_null() && cs.as_str().is_some_and(|s| s != "destination" && s != "source") {
            return Err(ApiFailure::unprocessable("invalid_collision_survivor", "collision_survivor must be \"destination\" or \"source\""));
        }
    }
    let req: crate::schemas::MoveAssetRequest = serde_json::from_value(value)
        .map_err(|e| ApiFailure::unprocessable("invalid_body", format!("invalid move body: {e}")))?;

    crate::access::require_asset_in(pool.inner(), user.id, source_portfolio_id, asset_id, crate::access::Access::Owner)
        .await.map_err(ApiFailure::from_status)?;
    crate::access::require(pool.inner(), user.id, req.destination_portfolio_id, crate::access::Access::Owner)
        .await.map_err(ApiFailure::from_status)?;

    crate::services::move_assets::move_asset(pool.inner(), user.id, source_portfolio_id, asset_id, &req)
        .await.map(Json).map_err(ApiFailure::from_move_error)
}
```

Import `rocket::data::ToByteUnit` and `rocket::response::Responder`; if `Data::open` returns a `DataStream` whose `.into_bytes()` type needs `ToByteUnit`, follow the existing `api_routes/backup.rs` body-read pattern.

- [ ] **Step 3: Mount and publish the route**

In `lib.rs`, add `api_routes::portfolios::move_asset` to the `/api/portfolios` mount. In `openapi.rs`, add the handler path and register `schemas::{MoveAssetRequest, MoveAssetResponse, CollisionSurvivor}`. In `tests/route_coverage_test.rs`:

- add `("POST", "/api/portfolios/<source_portfolio_id>/assets/<asset_id>/move", Some(Access::Owner))`
- change `PROTECTED_ROUTES.len()` and `checked` from `29` to `30`
- change `with_level` from `18` to `19`
- update the adjacent count comments (`eleven routes authenticate without checking an id` stays 11 because 30 - 19 = 11).

- [ ] **Step 4: Add route tests**

`tests/move_assets_route_test.rs` uses `common::{build_rocket, db_with_user, seed_asset, seed_portfolio, seed_transaction}` and two users. Cover:

- `200` response fields and actual move (including source-survivor choice);
- another user's source, destination, or asset returns `404` with `ApiError.error == "not_found"`;
- same portfolio after auth returns `400 same_portfolio`, with no DB change;
- malformed JSON, non-object body, and invalid `collision_survivor` return `422` with `ApiError` bodies and the OpenAPI document contains the path and response statuses;
- identity ambiguity and split conflict return `409` with stable codes and no changes;
- `Retryable` mapping is covered by a unit test on `ApiFailure::from_move_error(MoveError::Retryable)` asserting status `503`, `Retry-After: 2`, and body `{"error":"service_unavailable", ...}`;
- a failed merge rolls back every row (compare whole-table snapshots before/after).

- [ ] **Step 5: Regenerate docs/types, run tests, commit**

```bash
cd /home/coder/wt-portfolio-prism-move-assets/backend_rust
cargo test --test move_assets_route_test --test route_coverage_test --test openapi_test
cargo run --bin backend_rust -- --print-openapi > ../docs/openapi/openapi.json
cd ../frontend && npm run generate-types
cd ../backend_rust
git add src/api_routes/portfolios.rs src/lib.rs src/openapi.rs tests/route_coverage_test.rs tests/move_assets_route_test.rs ../docs/openapi/openapi.json ../frontend/src/types/api.d.ts
git commit -m "feat(move): expose asset move route with ApiError contract"
```

---

### Task 6: Portfolio deletion provenance conflict

**Spec:** §11, §14 item 7.

**Files:**
- Modify: `backend_rust/src/api_routes/portfolios.rs`
- Modify: `backend_rust/tests/portfolios_test.rs`
- Create: `backend_rust/tests/portfolio_delete_test.rs`
- Create: `frontend/src/utils/portfolioDelete.ts`
- Modify: `frontend/src/App.tsx`
- Create/Modify test: `frontend/src/test/utils/PortfolioDelete.test.ts`, `frontend/src/test/components/AppPortfolioSelect.test.tsx`

**Interfaces:**
- `DELETE /api/portfolios/<id>` returns `204`, or `ApiFailure` JSON: `409 portfolio_provenance_references` with `transactions` count, or `409 portfolio_has_assets`; provenance conflict wins when both apply; 404/500 JSON through `ApiFailure`.
- Frontend helper `deletePortfolioMessage(status: number, body: unknown): string` returns `body.detail` for `portfolio_provenance_references`, the existing assets sentence for `portfolio_has_assets` or a legacy bare 409, and a generic sentence otherwise.

- [ ] **Step 1: Change `delete_portfolio` to `Result<Status, ApiFailure>`**

Change the signature and map `require` errors with `ApiFailure::from_status`. After the portfolio existence/name query:

```rust
let name = portfolio.name.clone();
let provenance_count: i64 = sqlx::query_scalar!(
    r#"SELECT COUNT(*) AS "count!" FROM transactions WHERE provenance_portfolio_id = $1"#,
    id
).fetch_one(pool.inner()).await.map_err(|_| ApiFailure::internal("could not count provenance references"))?;
if provenance_count > 0 {
    return Err(ApiFailure::new(
        Status::Conflict,
        "portfolio_provenance_references",
        format!("Cannot delete portfolio “{name}”: {provenance_count} transaction(s) still list it as their provenance portfolio."),
        Some(provenance_count),
    ));
}
let asset_count: i64 = sqlx::query_scalar!(
    r#"SELECT COUNT(*) AS "count!" FROM assets WHERE portfolio_id = $1"#,
    id
).fetch_one(pool.inner()).await.map_err(|_| ApiFailure::internal("could not count assets"))?;
if asset_count > 0 {
    return Err(ApiFailure::new(
        Status::Conflict,
        "portfolio_has_assets",
        format!("Cannot delete portfolio “{name}”: it still contains assets."),
        None,
    ));
}
```

On the final `DELETE FROM portfolios`, map a foreign-key violation specifically by constraint name:

```rust
fn is_provenance_fk(e: &sqlx::Error) -> bool {
    matches!(e, sqlx::Error::Database(db)
        if db.code().as_deref() == Some("23503")
            && db.constraint() == Some("transactions_provenance_portfolio_id_fkey"))
}
```

If `is_provenance_fk(&e)`: re-query the portfolio name and provenance count and return the provenance `ApiFailure::new(409, "portfolio_provenance_references", detail, Some(count))`. Any other database error returns `ApiFailure::internal("could not delete portfolio")`; never map an `assets.portfolio_id` FK race to provenance. Update the utoipa response list to document 404/409 both conflict codes/500 with `ApiError` body.

- [ ] **Step 2: Backend tests**

`tests/portfolio_delete_test.rs`:

```rust
mod common;
use common::{build_rocket, db_with_user, seed_asset, seed_portfolio, seed_transaction};
use rocket::http::{ContentType, Status};
use rocket::local::asynchronous::Client;
use serde_json::json;

#[tokio::test]
async fn provenance_and_asset_conflicts_return_their_own_409_codes() {
    let (pool, user) = db_with_user("portfolio_delete_conflicts").await;
    let origin = seed_portfolio(&pool, user, "Origin", "USD").await;
    let holder = seed_portfolio(&pool, user, "Holder", "USD").await;
    let asset = seed_asset(&pool, holder, "VTI", "Vanguard").await;
    let tx = seed_transaction(&pool, asset, "BUY", 1.0, 100.0, 0.0).await;
    // Point the transaction at the empty Origin portfolio: provenance now blocks deleting Origin.
    sqlx::query("UPDATE transactions SET provenance_portfolio_id = $1 WHERE id = $2")
        .bind(origin).bind(tx).execute(&pool).await.unwrap();
    let client = Client::tracked(build_rocket(pool.clone(), user)).await.unwrap();

    let resp = client.delete(format!("/api/portfolios/{origin}")).dispatch().await;
    assert_eq!(resp.status(), Status::Conflict);
    let body: serde_json::Value = resp.into_json().await.unwrap();
    assert_eq!(body["error"], "portfolio_provenance_references");
    assert_eq!(body["transactions"], 1);
    assert!(body["detail"].as_str().unwrap().contains("Origin"));

    // Holder has an asset, but its provenance already points elsewhere only if we move it;
    // first test Holder while it holds both asset and provenance by pointing tx back.
    sqlx::query("UPDATE transactions SET provenance_portfolio_id = $1 WHERE id = $2")
        .bind(holder).bind(tx).execute(&pool).await.unwrap();
    let resp = client.delete(format!("/api/portfolios/{holder}")).dispatch().await;
    assert_eq!(resp.status(), Status::Conflict);
    assert_eq!(resp.into_json::<serde_json::Value>().await.unwrap()["error"], "portfolio_provenance_references");

    // An empty-without-provenance portfolio with an asset returns portfolio_has_assets.
    let plain = seed_portfolio(&pool, user, "Plain", "USD").await;
    seed_asset(&pool, plain, "BND", "Bonds").await;
    let resp = client.delete(format!("/api/portfolios/{plain}")).dispatch().await;
    assert_eq!(resp.status(), Status::Conflict);
    assert_eq!(resp.into_json::<serde_json::Value>().await.unwrap()["error"], "portfolio_has_assets");

    // Removing the referencing transaction makes Origin deletable.
    let resp = client.delete(format!("/api/transactions/{tx}")).dispatch().await;
    assert_eq!(resp.status(), Status::NoContent);
    let resp = client.delete(format!("/api/portfolios/{origin}")).dispatch().await;
    assert_eq!(resp.status(), Status::NoContent);
}
```

Add a `#[cfg(test)]` unit test in `api_routes/portfolios.rs` against `crate::test_db::test_pool` that executes both `DELETE FROM portfolios` failures directly and asserts `is_provenance_fk(&err)` is false for the asset's `assets_portfolio_id_fkey` error and true for the provenance FK error; the exact constraint names are also pinned by `tests/foreign_keys_test.rs`.

Update `tests/portfolios_test.rs::test_delete_portfolio_with_assets_returns_conflict` to assert the JSON body `error == "portfolio_has_assets"` as well as status 409.

- [ ] **Step 3: Frontend helper and handler**

`frontend/src/utils/portfolioDelete.ts`:

```ts
interface DeleteBody { error?: string; detail?: string; transactions?: number }

export function deletePortfolioMessage(status: number, body: unknown): string {
  if (status !== 409) return 'Failed to delete portfolio';
  const b = (body ?? {}) as DeleteBody;
  if (b.error === 'portfolio_provenance_references') {
    return b.detail ?? 'This portfolio is still referenced as transaction provenance.';
  }
  return 'Cannot delete portfolio: it still contains assets. Remove all assets first.';
}
```

In `App.tsx::handleDeletePortfolio`, read the response body once before branching:

```ts
const body = res.status === 409 ? await res.json().catch(() => null) : null;
if (res.status === 409) {
  alert(deletePortfolioMessage(409, body));
  setLoading(false);
  return;
}
```

An unparseable/bare 409 falls back to the assets sentence, preserving the existing behavior. Add `PortfolioDelete.test.ts` for both `error` codes and the null-body fallback; add an `AppPortfolioSelect.test.tsx` case where DELETE returns `{error:"portfolio_provenance_references", detail:"Cannot delete…", transactions:4}` and assert the provenance sentence is alerted.

- [ ] **Step 4: Regenerate OpenAPI/types, run tests, commit**

```bash
cd /home/coder/wt-portfolio-prism-move-assets/backend_rust
cargo test --test portfolio_delete_test --test portfolios_test --test foreign_keys_test
cargo run --bin backend_rust -- --print-openapi > ../docs/openapi/openapi.json
cd ../frontend
npm run generate-types
npm test -- PortfolioDelete AppPortfolioSelect
npm run typecheck
cd .. && git add backend_rust/src/api_routes/portfolios.rs backend_rust/tests/portfolios_test.rs backend_rust/tests/portfolio_delete_test.rs frontend/src/utils/portfolioDelete.ts frontend/src/App.tsx frontend/src/test/utils/PortfolioDelete.test.ts frontend/src/test/components/AppPortfolioSelect.test.tsx docs/openapi/openapi.json frontend/src/types/api.d.ts
git commit -m "feat(portfolios): report provenance conflicts on delete"
```

---

### Task 7: Move asset UI flow

**Spec:** §9, §14 item 10.

**Files:**
- Create: `frontend/src/components/MoveAssetDialog.tsx`
- Modify: `frontend/src/components/PortfolioDetail.tsx`
- Modify: `frontend/src/App.tsx`
- Test: `frontend/src/test/components/MoveAssetDialog.test.tsx`, `frontend/src/test/components/AppMoveAsset.test.tsx`
- Modify tests: all `PortfolioDetail` render helpers to pass `onMoveAsset`.

**Interfaces:**
- `MoveAssetDialog` props: `{ asset: Asset; sourcePortfolio: Portfolio; portfolios: Portfolio[]; onClose: () => void; onSuccess: (destinationPortfolioId: number) => Promise<void>; onRefresh: () => Promise<void>; }`.
- `PortfolioDetail` gains `onMoveAsset: (assetId: number) => void`.
- App state `moveAssetId: number | null`; the dialog renders only for `currentPortfolio` and its asset.

- [ ] **Step 1: Build `MoveAssetDialog.tsx`**

Two views in one component:

1. Destination form: checkbox/radio list of `portfolios.filter(p => p.id !== sourcePortfolio.id)`, a required destination, `collision_survivor` select with `destination` default and `source`, buttons Cancel / Review move. No request is made here.
2. Confirmation modal: displays source and destination names and `base_currency`s, the selected survivor policy with the note that the source survives when no collision exists, the BUY/SELL/SPLIT provenance retention and exact-duplicate split rule, a merge P&L warning, and (only when `sourcePortfolio.base_currency !== destination.base_currency`) the cross-currency warning. Buttons Back / Cancel / Confirm move; only Confirm calls:

```ts
const res = await apiFetch(`${API_BASE}/portfolios/${sourcePortfolio.id}/assets/${asset.id}/move`, {
  method: 'POST',
  headers: { 'Content-Type': 'application/json' },
  body: JSON.stringify({
    destination_portfolio_id: destinationId,
    collision_survivor: collisionSurvivor,
  }),
});
```

On success `await onSuccess(destinationId)` and close. On any non-ok response, parse `{ error, detail, transactions }` (nullable) and show `detail` or a generic error; on `409` call `await onRefresh()` before re-enabling Confirm. Never show success on failure or update the portfolio list optimistically.

- [ ] **Step 2: Wire the holding-row action and App handlers**

In `PortfolioDetail.tsx`, add the prop and render an action button beside the Delete asset button:

```tsx
<button
  title="Move Asset"
  aria-label={`Move ${assetModel.symbol} to another portfolio`}
  onClick={() => onMoveAsset(assetModel.id)}
  style={{ background: 'transparent', border: 'none', cursor: 'pointer', color: 'var(--text-primary)' }}
>
  <ArrowRightLeft size={16} />
</button>
```

Import `ArrowRightLeft` from `lucide-react`. In `App.tsx`, add `const [moveAssetId, setMoveAssetId] = useState<number | null>(null)`, pass `onMoveAsset={setMoveAssetId}` to `PortfolioDetail`, and render:

```tsx
{moveAssetId !== null && currentPortfolio && (() => {
  const asset = currentPortfolio.assets.find(a => a.id === moveAssetId);
  return asset ? <MoveAssetDialog
    asset={asset}
    sourcePortfolio={currentPortfolio}
    portfolios={portfolios}
    onClose={() => setMoveAssetId(null)}
    onRefresh={async () => {
      await fetchPortfolios();
      if (selectedId) await fetchPortfolioData(selectedId);
    }}
    onSuccess={async (destinationId) => {
      await fetchPortfolios();
      if (selectedId) await fetchPortfolioData(selectedId);
      selectPortfolio(destinationId);
      await fetchPortfolioData(destinationId);
      setMoveAssetId(null);
    }}
  /> : null;
})()}
```

Refresh both portfolios and reports before/while selecting the destination as shown; keep `setLoading`/error handling consistent with the existing handlers.

- [ ] **Step 3: Component and App integration tests**

`MoveAssetDialog.test.tsx` with MSW:

- lists only other portfolios and disables/refuses Review without a destination;
- Review opens confirmation showing `base_currency` values, selected policy, provenance/split rule, merge warning; assert no `/move` request has been made;
- Cancel/close sends no request and does not call `onSuccess`;
- Confirm sends exactly `{ destination_portfolio_id, collision_survivor }` and calls `onSuccess`;
- cross-currency warning compares `base_currency` (use two portfolios with the same `currency` but different `base_currency`);
- a `409` response shows its `detail`, calls `onRefresh`, and never calls `onSuccess`.

`AppMoveAsset.test.tsx` renders App with two portfolios, clicks the `Move ... to another portfolio` button, confirms, and asserts both portfolio detail/list requests are refreshed and the destination becomes selected.

- [ ] **Step 4: Run frontend checks and commit**

```bash
cd /home/coder/wt-portfolio-prism-move-assets/frontend
npm run typecheck
npm test -- MoveAssetDialog AppMoveAsset PortfolioDetail
npm run lint
git add src
git commit -m "feat(move): add move asset dialog and refresh flow"
```

---

### Task 8: Backup v3 format, closure export, and ref-mapped restore

**Spec:** §12, §14 item 9.

**Files:**
- Modify: `backend_rust/src/backup/mod.rs`
- Modify: `backend_rust/src/backup/export.rs`
- Modify: `backend_rust/src/backup/restore.rs`
- Modify: `backend_rust/src/backup/schema.rs`
- Modify: `backend_rust/src/api_routes/backup.rs`
- Modify: `backend_rust/src/backup/detail.rs` (test literals only)
- Create: `backend_rust/tests/backup_provenance_test.rs`
- Modify: `backend_rust/tests/backup_test.rs`, `backend_rust/src/backup/*` unit tests
- Generate: `docs/backup-schema/v3.json`
- Modify: `docs/backup-schema/README.md`, `.github/workflows/ci.yml`

**Interfaces:**
- `BundleTransaction` adds `pub provenance_portfolio_ref: String` (JSON key `provenance_portfolio_ref`, required).
- `CURRENT_SCHEMA_VERSION = 3`, `ACCEPTED_VERSIONS = &[1, 2, 3]`.
- `backup::export::build(pool, user_id, portfolio_ids, include_prices)` (adds `user_id` for ownership validation inside the snapshot).
- `DbFailure` adds `Unselected(Vec<i64>)` mapping to 422; export route formats the missing IDs.
- `backup::restore::apply` inserts all portfolios first, builds `HashMap<String, i64>`, then assets/transactions using the mapped provenance portfolio ID.

- [ ] **Step 1: Extend the bundle model, upgrader, and validation**

In `backup/mod.rs`, add to `BundleTransaction`:

```rust
/// Portfolio ref naming the transaction's original portfolio.
pub provenance_portfolio_ref: String,
```

Set `CURRENT_SCHEMA_VERSION = 3` and `ACCEPTED_VERSIONS = &[1, 2, 3]`. Update `upgrade_to_current` so v1/v2 both get v3:

```rust
if from < 3 {
    if let Some(portfolios) = value.get_mut("portfolios").and_then(|v| v.as_array_mut()) {
        for p in portfolios {
            let Some(p_ref) = p.get("ref").and_then(|v| v.as_str()).map(str::to_string) else { continue; };
            if let Some(assets) = p.get_mut("assets").and_then(|v| v.as_array_mut()) {
                for a in assets {
                    if let Some(txs) = a.get_mut("transactions").and_then(|v| v.as_array_mut()) {
                        for t in txs {
                            if let Some(obj) = t.as_object_mut() {
                                obj.insert("provenance_portfolio_ref".to_string(), serde_json::Value::String(p_ref.clone()));
                            }
                        }
                    }
                }
            }
        }
    }
    value["schema_version"] = serde_json::json!(3);
}
```

In `collect`, before the portfolio loop build `let portfolio_refs: HashSet<&str> = bundle.portfolios.iter().map(|p| p.bundle_ref.as_str()).collect();`. In the transaction loop add:

```rust
if t.provenance_portfolio_ref.is_empty() {
    push(format!("{tp}.provenance_portfolio_ref"), "must not be empty".into());
} else if !portfolio_refs.contains(t.provenance_portfolio_ref.as_str()) {
    push(format!("{tp}.provenance_portfolio_ref"),
        format!("{:?} is not a portfolio ref in this bundle", t.provenance_portfolio_ref));
}
```

Update all `BundleTransaction` literals in `backup/{mod,detail,restore}.rs` tests.

- [ ] **Step 2: Export closure inside the snapshot**

In `backup/export.rs`:

```rust
pub async fn build(
    pool: &DbPool,
    user_id: i64,
    portfolio_ids: &[i64],
    include_prices: bool,
) -> Result<Bundle, DbFailure> {
    let mut tx = begin_read_tx(pool).await?;
    let bundle = build_in(&mut tx, user_id, portfolio_ids, include_prices).await?;
    tx.commit().await.map_err(classify)?;
    Ok(bundle)
}
```

In `build_in`, before building portfolios:

1. Start `pending` with selected IDs; `visited` empty; `missing` empty.
2. For each pending ID, query owned portfolios: `SELECT id, owner_id FROM portfolios WHERE id = ANY($1)`. If any requested ID is missing or `owner_id != Some(user_id)`, return `Err(DbFailure::Missing)` (route maps 404).
3. Query provenance refs from assets in each visited/unselected referenced portfolio:
   `SELECT DISTINCT t.provenance_portfolio_id FROM transactions t JOIN assets a ON a.id = t.asset_id WHERE a.portfolio_id = ANY($1)`.
   Add each referenced ID to pending if not visited; if not in `portfolio_ids`, record in `missing`.
4. Continue until pending empty (transitive closure). If `missing` is non-empty, return `Err(DbFailure::Unselected(missing_sorted_deduped))`; do not emit any bundle.
5. Build `refs: HashMap<i64, String>` for selected IDs using the existing `format!("p{id}")` values, and pass it to `assets_for`. In `assets_for`, select `t.provenance_portfolio_id` with the transaction columns; map it via `refs.get(&tx.provenance_portfolio_id).ok_or(DbFailure::Other)?.clone()` into `BundleTransaction.provenance_portfolio_ref` (never emit a ref absent from `bundle.portfolios`).

Add `DbFailure::Unselected(Vec<i64>)` to `backup/export.rs` with status `422`; in `api_routes/backup.rs::export`, map it to `fail(Status::UnprocessableEntity, format!("the selection does not include provenance portfolio(s): {}", ids...))` and pass `user.id` to `build`. Update all `backup_export::build` callers/tests in `tests/backup_test.rs` (including the error tests) and any helper in `backup_portability_test.rs`.

- [ ] **Step 3: Restore with two-pass portfolio mapping**

In `backup/restore.rs::apply` (both copy and replace modes share the same insert path):

```rust
let mut portfolio_ids = Vec::with_capacity(bundle.portfolios.len());
let mut portfolio_map = std::collections::HashMap::with_capacity(bundle.portfolios.len());
for p in &bundle.portfolios {
    let new_portfolio: i64 = sqlx::query_scalar!(
        "INSERT INTO portfolios (name, description, currency, base_currency, owner_id)
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
        &p.name, p.description.as_deref(), &p.currency, &p.base_currency, user_id
    ).fetch_one(&mut *tx).await.map_err(classify)?;
    portfolio_ids.push(new_portfolio);
    portfolio_map.insert(p.bundle_ref.clone(), new_portfolio);
    inserted.portfolios += 1;
}
for p in &bundle.portfolios {
    let new_portfolio = *portfolio_map.get(&p.bundle_ref).expect("inserted above");
    for a in &p.assets {
        // existing asset insert using new_portfolio
        for t in &a.transactions {
            let provenance_portfolio_id = *portfolio_map
                .get(&t.provenance_portfolio_ref)
                .ok_or(ApplyError::Db(DbFailure::Other))?;
            // INSERT ... provenance_portfolio_id ... bind provenance_portfolio_id
        }
    }
}
```

Keep the existing price fan-out after the portfolio loop; `portfolio_ids` keeps bundle order. Replace mode's existing delete order (`split_sync`, transactions, assets, portfolios) stays; add a comment that this now clears provenance references before `ON DELETE RESTRICT` could fire.

- [ ] **Step 4: Schema artifacts, pins, CI, and docs**

Generate `docs/backup-schema/v3.json`:

```bash
cd /home/coder/wt-portfolio-prism-move-assets/backend_rust
cargo run --bin backend_rust -- --print-backup-schema > ../docs/backup-schema/v3.json
```

In `backup/schema.rs`, add the frozen v2 hash test using `68f2d409c2ad657d344e5e5cf29d0d869890d956837f4371db26fe5ec39bbe9c`, change the current-schema drift test to `docs/backup-schema/v3.json`, and update comments/messages. Update `docs/backup-schema/README.md` with a v3 section documenting `provenance_portfolio_ref`, the v2 freeze/pin, and v1/v2 upgrade behavior. Update `.github/workflows/ci.yml` `Backup schema is up to date` to diff against `v3.json` and message. Update `api_routes/backup.rs` response descriptions and tests' expected versions (`[1,2,3]`, export `3`; bump every rejected newer-version probe from `3` to `4` in `backup/mod.rs` and `tests/backup_test.rs`).

- [ ] **Step 5: Backup tests**

`tests/backup_provenance_test.rs` and additions to `tests/backup_test.rs`:

- v3 export of a portfolio with a transaction whose provenance is another selected portfolio emits that portfolio's `ref` (not containing portfolio, not DB ID);
- export with a selected transaction referencing an unselected portfolio returns `422`, lists all missing IDs including transitive ones, and writes no bundle/DB change;
- export missing/unowned referenced portfolio returns `404`;
- v1 and v2 bundles upgrade each transaction's provenance ref to its containing portfolio's ref;
- restore v3 with cross-portfolio provenance maps each transaction to the new portfolio ID, including copy and replace modes; replace mode succeeds with provenance FK present;
- validation rejects empty/unknown/asset-ref values for `provenance_portfolio_ref`;
- `backup/schema.rs` v1/v2 pins and v3 drift guard pass; `schema.rs` current output byte-equals `v3.json`.

- [ ] **Step 6: Run focused tests and commit**

```bash
cd /home/coder/wt-portfolio-prism-move-assets/backend_rust
cargo test --test backup_provenance_test --test backup_test --test export_snapshot_test --test restore_concurrency_test
cargo test --lib backup
cd ..
git add backend_rust/src/backup backend_rust/src/api_routes/backup.rs backend_rust/tests/backup_test.rs backend_rust/tests/backup_provenance_test.rs docs/backup-schema/v3.json docs/backup-schema/README.md .github/workflows/ci.yml
git commit -m "feat(backup): add v3 provenance refs and snapshot closure"
```

---

### Task 9: Full gate run and integration verification

**Spec:** §14 final paragraph and all acceptance tests.

**Files:** none expected; fix forward in the owning task if a gate fails.

- [ ] **Step 1: Run all backend gates in CI order**

```bash
cd /home/coder/wt-portfolio-prism-move-assets/backend_rust
nix-shell -p postgresql_18 --run 'bash scripts/dev-db.sh'
export DATABASE_URL=postgres://postgres@127.0.0.1:55432/prism
sqlx migrate run --no-dotenv
cargo sqlx prepare --check -- --all-targets
cargo test --test provenance_migration_test --test provenance_display_test --test move_assets_service_test --test move_assets_route_test --test portfolio_delete_test --test backup_provenance_test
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

Expected: every command exits 0. If `check_sqlx_cache.sh` fails, re-run `cargo sqlx prepare -- --all-targets` against the migrated database and commit the cache; do not bypass the gate.

- [ ] **Step 2: Run frontend and generated-artifact checks**

```bash
cd /home/coder/wt-portfolio-prism-move-assets/frontend
npm run lint
npm run typecheck
npm test
cd ../backend_rust
cargo run --bin backend_rust -- --print-openapi > /tmp/current_openapi.json
diff /tmp/current_openapi.json ../docs/openapi/openapi.json
cargo run --bin backend_rust -- --print-backup-schema > /tmp/current_backup_schema.json
diff /tmp/current_backup_schema.json ../docs/backup-schema/v3.json
```

Expected: all checks pass and both diffs are empty. Confirm `git status --short` has no generated drift and only intended source/docs changes remain.

- [ ] **Step 3: Verify the acceptance matrix**

Run the named tests and check each spec §14 item maps to a passing test: 1 no-collision reparent, 2 both merge survivors + pooled-lot P&L, 3 split dedupe/refusal, 4 identity/currency/provider/multiple-collision refusals, 5 cross-currency reparent + compatible merge, 6 provenance backfill/write/display/CSV, 7 delete provenance + asset conflicts + UI, 8 authorization/404 + 400/422, 9 backup v3 round-trip/upgrade/replace/export closure, 10 UI dialogs/cancel/confirm/refresh/warnings/409, 11 atomicity/retryable 503, 12 split-sync deletion on merge. If any item has no named test, add it to the owning task before the final commit.

- [ ] **Step 4: Commit any fixes and hand off**

If Step 1–3 required changes, commit them in the owning task’s style (do not squash unrelated tasks). Report the commit list, commands with exit codes, test/gate evidence, and any residual risks.
