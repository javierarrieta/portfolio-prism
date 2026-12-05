# Slice 1a — Record Identity — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Status: executed — shipped 2026-12-02** as `e09db93..b5f91df` on `feat/pricing-identity-1a`,
merged into `docs/pricing-identity-spec`. The checkboxes below were never ticked while the work was
being done, so they read as outstanding when they are not; they were left as written rather than
reconstructed after the fact.

**Goal:** Store `isin` + `exchange` on an asset, derive a provider symbol behind a testable resolver seam, cache it in `asset_pricing_identity`, carry the venue through the backup bundle, and give the operator a repair command — **without changing what any existing asset prices by.**

**Architecture:** A new `services::identity` module owns the `IdentityResolver` trait, the OpenFIGI adapter, the MIC table and the offline fake. The write path resolves *before* it acquires a connection and writes the asset row and its identity row in one transaction (`insert` keeps its signature by delegating to `insert_with_identity`). Read paths are untouched: no call site changes in this slice, so absence of a resolution is a cache miss and nothing that prices today prices differently.

**Tech Stack:** Rust (Rocket 0.5, SQLx 0.8, Postgres 18, `async-trait`, `reqwest`, `ring` for SHA-256), React untouched.

**Spec:** `docs/superpowers/specs/2026-12-01-pricing-identity-design.md` — read §4, §5.1–5.3, §7, §9 (the 1a block), §13 slice 1a, §13.1 and D1/D9/D10 alongside this plan.

## Global Constraints

- **Eleven backend gates**, in `AGENTS.md` order, must pass at every commit: `sqlx migrate run --no-dotenv`, `cargo sqlx prepare --check -- --all-targets`, `cargo test`, `check_access_gate.sh`, `check_pricing_seam.sh`, `check_backup_portability.sh`, `check_upload_path.sh`, `check_migrations.sh`, `check_sqlx_cache.sh`, `cargo clippy --all-targets`, `cargo build --release`. Five need `DATABASE_URL`; `nix-shell -p postgresql_18 --run 'bash scripts/dev-db.sh'` from `backend_rust/` prints one.
- **No read-path change.** `analytics.rs`, `stats_engine.rs`, `tax_engine.rs` and `currency_service.rs`'s price/rate functions are not edited in this slice. A task that finds itself editing them has drifted into 1b.
- **`historical_prices` is not touched.** No rename, no drop, no backfill, no key change (spec D4's `Refusal:`).
- **`assets.symbol` stays the printed label and the portfolio-unique key.** Nothing here prices from it *or* from a provider symbol — the switch is 1b.
- **No new crate in the build.** `async-trait` is already in the tree via `rmcp`; declaring it adds a declaration, not a crate (same reasoning `Cargo.toml` records for `ring`). `ring` supplies SHA-256 for the frozen-schema pin.
- **A resolution failure never fails a write.** No new `PricingError` variant, no change to the WARN-and-continue paths.
- **Dates `YYYY-MM-DD`; ISO 8601 UTC.** No locale formatting.

## Review Focus

The five failure modes the spec implies that no single task's tests fully cover. Each is pinned by a test in the task named beside it.

1. **A lowercase or unknown MIC must not become a 500.** `{"exchange":"xetr"}` normalises; `{"exchange":"ZZZZ"}` is a 400 naming the field. → Task 2.
2. **Two listings of one fund must both be storable, and a duplicate must still be refused.** `(isin, exchange)` with `IS NOT DISTINCT FROM`, including two null-venue rows with one ISIN. → Task 2.
3. **A provider outage during a save must still create the asset.** No identity row, no error, and the label keeps pricing. → Task 4.
4. **A restored bundle must keep the venue, and a v1 bundle must still restore.** → Task 6.
5. **The repair command must not guess and must not lie.** Dry run writes nothing; `Ambiguous` is printed and skipped; `--apply` writes only what was printed. → Task 7.

---

## File Structure

| File | Responsibility | Task |
| --- | --- | --- |
| `backend_rust/migrations/0007_asset_identity.sql` | column, index, table | 1 |
| `backend_rust/scripts/check_migrations.sh` | pins for the new column/CHECK/table | 1 |
| `backend_rust/tests/foreign_keys_test.rs` | seventh FK, cascading | 1 |
| `backend_rust/src/services/identity.rs` | trait, outcomes, MIC table, adapter, fake | 2, 3 |
| `backend_rust/src/services/error.rs` | `MicInvalid` → 400 | 2 |
| `backend_rust/src/services/assets.rs` | normalise/validate, `insert_with_identity` | 2, 4 |
| `backend_rust/src/schemas.rs` | `AssetCreate.exchange` | 2 |
| `backend_rust/src/api_routes/transactions.rs` | begin → resolve → insert → commit | 4 |
| `backend_rust/src/agent/staging.rs` | pre-resolve pass, `apply_with_resolver` | 4 |
| `backend_rust/src/api_routes/lookup.rs` | delegate to the resolver (one client) | 5 |
| `backend_rust/src/backup/{mod,export,restore,schema}.rs` | `v2`, frozen `v1`, upgrader dispatch | 6 |
| `docs/backup-schema/{README.md,v2.json}` | register entry, generated artifact | 6 |
| `.github/workflows/ci.yml` | diff `v2.json` | 6 |
| `backend_rust/src/main.rs`, `src/bin`-free flag | `--reresolve-identity` | 7 |
| `docs/openapi/openapi.json`, `frontend/src/types/api.d.ts` | regenerated | 8 |

---

### Task 1: Migration `0007` and its gates

**Spec:** §4, D9, §9's 1a gate block.

**Files:**
- Create: `backend_rust/migrations/0007_asset_identity.sql`
- Modify: `backend_rust/scripts/check_migrations.sh`
- Modify: `backend_rust/tests/foreign_keys_test.rs:99-170`

**Interfaces:**
- Produces: table `asset_pricing_identity(asset_id, provider, provider_symbol, source, currency, resolved_at)`; column `assets.exchange`; index `assets_portfolio_isin`. Later tasks write these and nothing else.

- [ ] **Step 1: Write the migration**

```sql
-- 0007: record asset identity without touching how prices are stored.
--
-- Additive on purpose. `historical_prices` keeps its (symbol, date) key in this slice; the
-- split into asset_prices/fx_rates is a separate specification with its own rollback.

ALTER TABLE assets ADD COLUMN exchange TEXT NULL
    CHECK (exchange IS NULL OR exchange = upper(exchange));

CREATE INDEX assets_portfolio_isin ON assets (portfolio_id, isin);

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

- [ ] **Step 2: Apply it and watch `check_migrations.sh` fail**

Run: `cd backend_rust && sqlx migrate run --no-dotenv && bash scripts/check_migrations.sh`
Expected: FAIL — the header's "all 55 columns of the eight tables" count no longer matches, and nothing pins the new objects. (If it passes, the header is not checked and Step 3 is still required: the pins are the substance.)

- [ ] **Step 3: Add the pins**

In `scripts/check_migrations.sh`, add a CHECK-pinning function beside `want_type_check` (`:192`), copying its shape:

```sh
# `assets.exchange` is stored uppercase, and this CHECK is the cheap half of the MIC rule —
# the other half is the table lookup in `services::assets::insert`. Pinned by exact
# definition for the reason `want_asset_symbol_index` states: a `\d` listing cannot tell a
# case-folding CHECK from a membership CHECK.
want_assets_exchange_check() {
  local d
  d=$(q "select coalesce(pg_get_constraintdef(oid), '') from pg_constraint
          where conrelid = 'public.assets'::regclass and conname = 'assets_exchange_check'") \
    || { echo "FAIL could not read assets_exchange_check from $DATABASE_URL"; exit 1; }
  [ -n "$d" ] \
    || { echo "FAIL assets has no exchange CHECK in $DATABASE_URL: migration 0007 has not been applied here"; exit 1; }
  case "$d" in
    *"upper(exchange)"*) echo "ok   assets.assets_exchange_check folds to upper(exchange)" ;;
    *) echo "FAIL assets_exchange_check is '$d', expected the upper(exchange) form"; exit 1 ;;
  esac
}
```

Then, in the pin list, add:

```sh
want assets exchange text
want_assets_exchange_check
want_notnull asset_pricing_identity asset_id
want_notnull asset_pricing_identity provider
want_notnull asset_pricing_identity provider_symbol
want_notnull asset_pricing_identity source
want_notnull asset_pricing_identity resolved_at
want_pk asset_pricing_identity "PRIMARY KEY (asset_id, provider)"
```

Update the header's counts (`:4-6`) to the numbers the script now reports — run it and copy them rather than computing by hand.

- [ ] **Step 4: Run the gate**

Run: `bash scripts/check_migrations.sh`
Expected: PASS, and it names each new pin.

- [ ] **Step 5: Write the failing FK test change**

`tests/foreign_keys_test.rs:99` asserts exactly six FKs and none cascading. Add the seventh to `expected`, in constraint-name order, with `confdeltype` `c`:

```rust
        // A derived, regenerable cache. Deleting an asset must take its resolution with it:
        // a row pointing at a deleted asset is not a record of anything, and the alternative
        // (NO ACTION) would make an asset delete fail until the cache was cleared by hand.
        // This is the one cascade in the schema, and the reason the other six are not is in
        // the comments above.
        (
            "asset_pricing_identity_asset_id_fkey".to_string(),
            "FOREIGN KEY (asset_id) REFERENCES assets(id) ON DELETE CASCADE".to_string(),
            "assets".to_string(),
            "c".to_string(),
        ),
```

Rename the test to `the_schema_has_exactly_seven_foreign_keys_and_one_of_them_cascades` and update its doc comment: the "none cascades" claim is now "one does, and here is why".

- [ ] **Step 6: Run it**

Run: `cargo test --test foreign_keys_test`
Expected: PASS.

- [ ] **Step 7: Regenerate the OpenAPI document (the schema did not change, so this should be a no-op — prove it)**

Run: `cargo run --bin backend_rust -- --print-openapi > ../docs/openapi/openapi.json && git diff --stat ../docs/openapi/openapi.json`
Expected: no diff. If there is one, the schema change leaked into a type.

- [ ] **Step 8: Commit**

```bash
git add migrations/0007_asset_identity.sql scripts/check_migrations.sh tests/foreign_keys_test.rs
git commit -m "feat(schema): 0007 adds a venue, an ISIN index and the identity cache

Additive only: historical_prices is untouched, so the old binary keeps serving while
the new one rolls and there is no window between migrating and deploying.

The one cascade in the schema is the derived cache: deleting an asset must take its
resolution with it, and NO ACTION would make an asset delete fail until someone
cleared the cache by hand."
```

---

### Task 2: MIC normalisation, validation, and the widened ISIN check

**Spec:** D1, §5.2's last paragraph, §4's comment on the CHECK.

**Files:**
- Create: `backend_rust/src/services/identity/mic.rs` (or `src/services/identity.rs` if kept single-file)
- Modify: `backend_rust/src/services/error.rs`
- Modify: `backend_rust/src/schemas.rs` (`AssetCreate`)
- Modify: `backend_rust/src/services/assets.rs:71-93`
- Test: `backend_rust/tests/write_seam_test.rs`

**Interfaces:**
- Produces: `pub fn normalise_mic(raw: &str) -> Result<Option<String>, MicError>`; `pub fn validate_mic(mic: &str) -> bool`; `WriteError::MicInvalid`. Task 4 calls both; Task 6's `collect()` calls `validate_mic`.

- [ ] **Step 1: Write the failing tests**

In `tests/write_seam_test.rs`, beside the existing `IsinExists` cases (`:183-208`):

```rust
#[tokio::test]
async fn two_listings_of_one_fund_can_both_be_stored() {
    // One ISIN, two venues, one portfolio: the case D1 exists for. The check that used to
    // refuse this is `SELECT id … WHERE portfolio_id = $1 AND isin = $2`.
    let (pool, _) = db_with_user("two_listings_one_fund").await;
    let port = seed_portfolio(&pool, 1, "Listings", "EUR").await;

    let a = insert(&mut *pool.acquire().await.unwrap(), port, &create_with("VWCE", Some("IE00BK5BQT80"), Some("XETR"))).await;
    let b = insert(&mut *pool.acquire().await.unwrap(), port, &create_with("VWCE2", Some("IE00BK5BQT80"), Some("XAMS"))).await;
    assert!(a.is_ok(), "first listing: {a:?}");
    assert!(b.is_ok(), "second listing of the same ISIN at another venue: {b:?}");
}

#[tokio::test]
async fn the_same_isin_at_the_same_venue_is_still_refused() {
    let (pool, _) = db_with_user("same_isin_same_venue").await;
    let port = seed_portfolio(&pool, 1, "Dup", "EUR").await;
    let mut conn = pool.acquire().await.unwrap();
    insert(&mut conn, port, &create_with("AAA", Some("IE00BK5BQT80"), Some("XETR"))).await.unwrap();
    let again = insert(&mut conn, port, &create_with("BBB", Some("IE00BK5BQT80"), Some("XETR"))).await;
    assert_eq!(again.unwrap_err(), WriteError::IsinExists);
}

#[tokio::test]
async fn two_null_venue_rows_with_one_isin_are_refused() {
    // `= NULL` would match nothing here and admit the duplicate the check exists for.
    let (pool, _) = db_with_user("null_venue_dup").await;
    let port = seed_portfolio(&pool, 1, "NullVenue", "EUR").await;
    let mut conn = pool.acquire().await.unwrap();
    insert(&mut conn, port, &create_with("AAA", Some("IE00BK5BQT80"), None)).await.unwrap();
    let again = insert(&mut conn, port, &create_with("BBB", Some("IE00BK5BQT80"), None)).await;
    assert_eq!(again.unwrap_err(), WriteError::IsinExists, "IS NOT DISTINCT FROM, not =");
}

#[tokio::test]
async fn a_lowercase_mic_is_stored_uppercase_not_500() {
    let (pool, _) = db_with_user("lowercase_mic").await;
    let port = seed_portfolio(&pool, 1, "Case", "EUR").await;
    let a = insert(&mut *pool.acquire().await.unwrap(), port, &create_with("AAA", None, Some("xetr"))).await
        .expect("a lowercase venue is normalised, not rejected by the CHECK");
    assert_eq!(a.exchange.as_deref(), Some("XETR"));
}

#[tokio::test]
async fn an_unknown_mic_is_a_named_refusal_not_a_database_error() {
    let (pool, _) = db_with_user("unknown_mic").await;
    let port = seed_portfolio(&pool, 1, "Unknown", "EUR").await;
    let bad = insert(&mut *pool.acquire().await.unwrap(), port, &create_with("AAA", None, Some("ZZZZ"))).await;
    assert_eq!(bad.unwrap_err(), WriteError::MicInvalid);
}
```

Add the helper beside the file's other fixtures:

```rust
fn create_with(symbol: &str, isin: Option<&str>, exchange: Option<&str>) -> AssetCreate {
    AssetCreate {
        symbol: symbol.to_string(),
        name: symbol.to_string(),
        asset_type: "STOCK".to_string(),
        sector: None,
        currency: "EUR".to_string(),
        isin: isin.unwrap_or("").to_string(),
        exchange: exchange.unwrap_or("").to_string(),
    }
}
```

- [ ] **Step 2: Run them and watch them fail to compile**

Run: `cargo test --test write_seam_test two_listings_one_fund`
Expected: FAIL — `AssetCreate` has no field `exchange`, and `Asset` has no field `exchange`. That is the correct first failure.

- [ ] **Step 3: Add the field and the MIC module**

`src/schemas.rs`, in `AssetCreate` (after `isin`):

```rust
    /// ISO 10383 MIC, stored uppercase. Empty means "the statement did not say".
    #[serde(default)]
    pub exchange: String,
```

`src/schemas.rs`, in `Asset` (the DB row struct, beside `isin`): `pub exchange: Option<String>,` — `SELECT * FROM assets` supplies it, so no query changes.

`src/services/identity.rs`:

```rust
//! Asset identity: an ISIN plus a venue, and the venue's mapping to a provider's dialect.

/// ISO 10383 venues this deployment's statements can produce, mapped to OpenFIGI's
/// `exchCode`. Hand-checked from OpenFIGI's published exchange-code list
/// (openfigi.com/about/exchange-codes) rather than generated: `/filter` is rate-limited to
/// 5 requests/minute anonymous, and a generator would be limited by the table it feeds.
///
/// A wrong row here produces `UnknownSymbol` (loud) or, worse, a different listing. The UI
/// shows the resolved symbol before anything is written, which is what catches the second.
const MIC_TO_EXCH_CODE: &[(&str, &str)] = &[
    ("XETR", "GY"),   // Xetra
    ("XFRA", "GF"),   // Frankfurt
    ("XSTU", "GS"),   // Stuttgart
    ("XMUN", "GM"),   // Munich
    ("XHAM", "HM"),   // Hamburg
    ("XBER", "GB"),   // Berlin
    ("XDUS", "GD"),   // Düsseldorf
    ("XHAN", "HA"),   // Hanover
    ("XWBO", "AV"),   // Vienna
    ("XSWX", "SW"),   // SIX Swiss
    ("XPAR", "FP"),   // Euronext Paris
    ("XAMS", "NA"),   // Euronext Amsterdam
    ("XBRU", "BB"),   // Euronext Brussels
    ("XLIS", "PL"),   // Euronext Lisbon
    ("XMIL", "IM"),   // Borsa Italiana
    ("XOSL", "NO"),   // Oslo
    ("XSTO", "SS"),   // Stockholm
    ("XCSE", "DC"),   // Copenhagen
    ("XHEL", "FH"),   // Helsinki
    ("XICE", "IC"),   // Iceland
    ("XLON", "LN"),   // London
    ("XMAD", "SM"),   // Madrid
    ("XWAR", "PW"),   // Warsaw
    ("XPRA", "CP"),   // Prague
    ("XBUD", "HB"),   // Budapest
    ("XATH", "GA"),   // Athens
    ("XDUB", "ID"),   // Dublin
    ("XTAE", "IT"),   // Tel Aviv
    ("XTKS", "JT"),   // Tokyo
    ("XHKG", "HK"),   // Hong Kong
    ("XASX", "AU"),   // Australia
    ("XTSE", "CT"),   // Toronto
    ("XNYS", "US"),   // NYSE
    ("XNAS", "US"),   // Nasdaq — same composite `US` code as NYSE; see `exch_code_for`
    ("ARCX", "US"),   // NYSE Arca
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicError {
    /// Not a MIC this table knows. A 400, not a 500.
    Unknown,
}

/// Uppercase and trim, then check membership. `Ok(None)` for an empty string: a statement
/// may not carry a venue, and an asset with no ISIN has nothing to resolve from anyway.
pub fn normalise_mic(raw: &str) -> Result<Option<String>, MicError> {
    let upper = raw.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return Ok(None);
    }
    if !validate_mic(&upper) {
        return Err(MicError::Unknown);
    }
    Ok(Some(upper))
}

pub fn validate_mic(mic: &str) -> bool {
    MIC_TO_EXCH_CODE.iter().any(|(m, _)| *m == mic)
}

/// The OpenFIGI exchange code for a MIC. `None` when the MIC is not in the table — the
/// caller decides whether that is a refusal (write path) or `UnknownSymbol` (read path).
pub fn exch_code_for(mic: &str) -> Option<&'static str> {
    MIC_TO_EXCH_CODE.iter().find(|(m, _)| *m == mic).map(|(_, c)| *c)
}
```

Register the module in `src/services/mod.rs`: `pub mod identity;`.

`src/services/error.rs`: add the variant and its mapping.

```rust
    /// The venue is not an ISO 10383 MIC this deployment knows.
    MicInvalid,
```
```rust
            WriteError::MicInvalid => Status::BadRequest,
```

- [ ] **Step 4: Normalise and validate in `insert`, and widen the ISIN query**

In `src/services/assets.rs`, immediately after `let symbol = create.symbol.to_uppercase();`:

```rust
    // Uppercase here for the same reason `symbol` and `isin` are: every caller stores the
    // same canonical form, and the column's CHECK only enforces that it *is* uppercase —
    // a lowercase MIC reaching it is a raw 23514, which maps to a 500.
    let exchange = normalise_mic(&create.exchange).map_err(|_| WriteError::MicInvalid)?;
```

Replace the ISIN check's query (`:82`) with:

```rust
            "SELECT id FROM assets WHERE portfolio_id = $1 AND isin = $2
               AND exchange IS NOT DISTINCT FROM $3",
            portfolio_id,
            &isin_upper,
            exchange.as_deref()
```

Add `exchange` to the INSERT (`:103-111`): the column list gains `exchange`, the values gain `$8`, and the bind `exchange.as_deref()` goes last.

- [ ] **Step 5: Run the tests**

Run: `cargo test --test write_seam_test`
Expected: PASS, all five new cases plus the existing ones.

- [ ] **Step 6: Prove the null-venue case fails without `IS NOT DISTINCT FROM`**

Temporarily change the predicate to `AND exchange = $3` and run `two_null_venue_rows_with_one_isin_are_refused`.
Expected: FAIL — the duplicate is admitted. **Revert.**

- [ ] **Step 7: Regenerate the artifacts**

Run: `cargo run --bin backend_rust -- --print-openapi > ../docs/openapi/openapi.json && cd ../frontend && npm run generate-types && cd .. && git diff --stat docs/openapi/openapi.json frontend/src/types/api.d.ts`
Expected: `AssetCreate.exchange` appears in both. Commit them with this task.

- [ ] **Step 8: Commit**

```bash
git add src/services/identity.rs src/services/mod.rs src/services/error.rs src/services/assets.rs \
        src/schemas.rs tests/write_seam_test.rs ../docs/openapi/openapi.json ../frontend/src/types/api.d.ts
git commit -m "feat(identity): a venue on the asset, with a MIC rule that refuses instead of 500s

insert normalises the MIC before it binds, so the column's CHECK enforces uppercase
rather than discovering it; an unknown MIC is WriteError::MicInvalid (400), not a raw
constraint violation.

The ISIN check widens to (isin, exchange) with IS NOT DISTINCT FROM: '= NULL' matches
nothing and would have admitted exactly the duplicate the check exists to refuse."
```

---

### Task 3: The resolver seam, its adapter, and its fake

**Spec:** §5.1, §5.2, §5.3, §7.

**Files:**
- Modify: `backend_rust/Cargo.toml` (declare `async-trait`)
- Modify: `backend_rust/src/services/identity.rs`
- Modify: `backend_rust/src/lib.rs` (`offline_identity_resolver`)
- Test: `backend_rust/src/services/identity.rs` (`mod tests`)

**Interfaces:**
- Produces: `IdentityResolver` (async, `resolve_many`, `provider`), `ResolveQuery`, `ResolveOutcome`, `Candidate`, `OpenFigiResolver::new(api_key: Option<String>)`, `offline_identity_resolver() -> Arc<dyn IdentityResolver>`. Tasks 4, 5, 7 consume these exact names.

- [ ] **Step 1: Write the failing tests**

In `src/services/identity.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    fn query(isin: &str, mic: Option<&str>) -> ResolveQuery<'_> {
        ResolveQuery { isin, mic }
    }

    #[tokio::test]
    async fn a_single_listing_resolves_without_a_venue() {
        let r = FakeResolver::new(vec![
            (vec!["US0378331005"], ResolveOutcome::Resolved { provider_symbol: "AAPL".into() }),
        ]);
        let out = r.resolve_many(&[query("US0378331005", None)]).await;
        assert_eq!(out, vec![ResolveOutcome::Resolved { provider_symbol: "AAPL".into() }]);
    }

    #[tokio::test]
    async fn several_listings_without_a_venue_are_ambiguous_not_a_guess() {
        // The rule this replaces picked `exchCode == "LX"` then the first row.
        let r = FakeResolver::new(vec![(
            vec!["IE00BK5BQT80"],
            ResolveOutcome::Ambiguous(vec![
                Candidate { provider_symbol: "VWCE.DE".into(), exch_code: "GY".into(), name: "Vanguard FTSE All-World".into() },
                Candidate { provider_symbol: "VWCE.AS".into(), exch_code: "NA".into(), name: "Vanguard FTSE All-World".into() },
            ]),
        )]);
        let out = r.resolve_many(&[query("IE00BK5BQT80", None)]).await;
        assert!(matches!(out[0], ResolveOutcome::Ambiguous(ref c) if c.len() == 2));
    }

    #[tokio::test]
    async fn one_outcome_per_query_in_order() {
        let r = FakeResolver::new(vec![
            (vec!["A"], ResolveOutcome::Resolved { provider_symbol: "A.X".into() }),
            (vec!["B"], ResolveOutcome::UnknownSymbol),
        ]);
        let out = r.resolve_many(&[query("A", None), query("B", None)]).await;
        assert_eq!(out.len(), 2);
        assert!(matches!(out[1], ResolveOutcome::UnknownSymbol));
    }

    #[test]
    fn the_mic_table_has_no_duplicate_mics_and_no_empty_codes() {
        for (mic, code) in MIC_TO_EXCH_CODE {
            assert_eq!(mic.len(), 4, "{mic} is not a four-letter MIC");
            assert!(!code.is_empty());
        }
        let mut seen: Vec<_> = MIC_TO_EXCH_CODE.iter().map(|(m, _)| *m).collect();
        seen.sort_unstable();
        let before = seen.len();
        seen.dedup();
        assert_eq!(seen.len(), before, "a MIC appears twice");
    }

    #[test]
    fn the_venue_maps_to_openfigis_dialect() {
        assert_eq!(exch_code_for("XETR"), Some("GY"));
        assert_eq!(exch_code_for("xetr"), None, "callers normalise first");
        assert_eq!(exch_code_for("ZZZZ"), None);
    }
}
```

- [ ] **Step 2: Run them and watch them fail to compile**

Run: `cargo test --lib services::identity`
Expected: FAIL — `FakeResolver`, `ResolveQuery`, `ResolveOutcome`, `Candidate` are undefined.

- [ ] **Step 3: Write the types and the trait**

Append to `src/services/identity.rs`:

```rust
use std::time::Duration;

/// One resolution request. `mic` is already normalised (§`normalise_mic`).
#[derive(Debug, Clone, Copy)]
pub struct ResolveQuery<'a> {
    pub isin: &'a str,
    pub mic: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub provider_symbol: String,
    pub exch_code: String,
    pub name: String,
}

/// §7's taxonomy, one variant per row. `Resolved` carries no currency: OpenFIGI returns
/// none, and slice 1a ships no adapter that could.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveOutcome {
    Resolved { provider_symbol: String },
    Ambiguous(Vec<Candidate>),
    NoUniversalId,
    UnknownSymbol,
    ProviderDown,
    RateLimited { retry_after: Option<Duration> },
}

/// Resolution only. Pricing keeps its socket seam (`src/test_provider.rs`, enforced by
/// `check_pricing_seam.sh`): a trait mock there would bypass URL building and response
/// parsing, which is the code that actually failed.
#[async_trait::async_trait]
pub trait IdentityResolver: Send + Sync {
    /// One outcome per query, order preserved. A transport failure is per item, never a
    /// whole-batch error: one rate-limited job must not discard the items that resolved.
    async fn resolve_many(&self, batch: &[ResolveQuery<'_>]) -> Vec<ResolveOutcome>;
    /// Which dialect `provider_symbol` is written in, so the write path can key the table.
    fn provider(&self) -> &'static str;
}
```

Add `async-trait = "0.1"` to `[dependencies]` with the comment that it is already in the tree via `rmcp`.

- [ ] **Step 4: Write the fake and the offline constructor**

```rust
/// A resolver whose answers are supplied by the test. The analogue of
/// `offline_pricing_service`: the seam exists so a test can answer without a network.
#[derive(Debug, Default)]
pub struct FakeResolver {
    scripted: std::collections::HashMap<String, ResolveOutcome>,
}

impl FakeResolver {
    pub fn new(rows: Vec<(Vec<&str>, ResolveOutcome)>) -> Self {
        let mut scripted = std::collections::HashMap::new();
        for (isins, outcome) in rows {
            for isin in isins {
                scripted.insert(isin.to_string(), outcome.clone());
            }
        }
        Self { scripted }
    }
}

#[async_trait::async_trait]
impl IdentityResolver for FakeResolver {
    async fn resolve_many(&self, batch: &[ResolveQuery<'_>]) -> Vec<ResolveOutcome> {
        batch
            .iter()
            .map(|q| {
                self.scripted
                    .get(q.isin)
                    .cloned()
                    .unwrap_or(ResolveOutcome::UnknownSymbol)
            })
            .collect()
    }
    fn provider(&self) -> &'static str {
        "openfigi"
    }
}

/// The resolver a test gets when it does not ask for one: every ISIN is `ProviderDown`,
/// which is the honest answer for "no network here" and the one that must never fail a
/// write (§7's import column).
pub fn offline_identity_resolver() -> std::sync::Arc<dyn IdentityResolver> {
    std::sync::Arc::new(FakeResolver::new(vec![(
        vec!["*"],
        ResolveOutcome::ProviderDown,
    )]))
}
```

`FakeResolver::new` maps `"*"` as a literal ISIN, which is wrong for a catch-all. Replace the body with an explicit fallback field instead:

```rust
#[derive(Debug)]
pub struct FakeResolver {
    scripted: std::collections::HashMap<String, ResolveOutcome>,
    fallback: ResolveOutcome,
}
impl FakeResolver {
    pub fn new(rows: Vec<(Vec<&str>, ResolveOutcome)>) -> Self {
        let mut scripted = std::collections::HashMap::new();
        for (isins, outcome) in rows {
            for isin in isins {
                scripted.insert(isin.to_string(), outcome.clone());
            }
        }
        Self { scripted, fallback: ResolveOutcome::UnknownSymbol }
    }
    pub fn always(outcome: ResolveOutcome) -> Self {
        Self { scripted: Default::default(), fallback: outcome }
    }
}
// in resolve_many: .unwrap_or_else(|| self.fallback.clone())
```

and `offline_identity_resolver()` becomes `Arc::new(FakeResolver::always(ResolveOutcome::ProviderDown))`.

- [ ] **Step 5: Run the tests**

Run: `cargo test --lib services::identity`
Expected: PASS.

- [ ] **Step 6: Write the adapter, with batching and the 429 rule**

```rust
/// OpenFIGI's `/v3/mapping`. Batches 10 ISINs per request anonymous, 100 with a key
/// (measured 2026-12-01), and never maps a 429 to "not found" — the bug `lookup.rs:102-106`
/// has today, which turns a rate-limited reimport into 300 "unknown symbol" answers.
pub struct OpenFigiResolver {
    client: reqwest::Client,
    api_key: Option<String>,
}

impl OpenFigiResolver {
    pub const MAX_JOBS_ANONYMOUS: usize = 10;
    pub const MAX_JOBS_WITH_KEY: usize = 100;

    pub fn new(api_key: Option<String>) -> Self {
        Self { client: reqwest::Client::new(), api_key }
    }

    pub fn batch_size(&self) -> usize {
        if self.api_key.is_some() { Self::MAX_JOBS_WITH_KEY } else { Self::MAX_JOBS_ANONYMOUS }
    }
}

#[derive(serde::Deserialize)]
struct FigiJob { data: Option<Vec<FigiRecord>>, error: Option<String> }

#[derive(serde::Deserialize)]
struct FigiRecord {
    ticker: Option<String>,
    name: Option<String>,
    #[serde(rename = "exchCode")] exch_code: Option<String>,
}
```

`resolve_many` chunks by `batch_size()`, and for each chunk:

```rust
    // A 429 is a distinct outcome, never a fall-through: see `RateLimited`.
    if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        let retry_after = resp.headers().get("retry-after")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<u64>().ok())
            .map(Duration::from_secs);
        return chunk.iter().map(|_| ResolveOutcome::RateLimited { retry_after }).collect();
    }
    if resp.status().is_server_error() {
        return chunk.iter().map(|_| ResolveOutcome::ProviderDown).collect();
    }
    // 404 / "no data" is `UnknownSymbol`, and a network error is `ProviderDown` — the two
    // must not be conflated (#92).
```

For each job, the outcome is: zero records → `UnknownSymbol`; one record → `Resolved`; more than one → `Resolved` only when the query carried a MIC whose `exch_code_for(mic)` selects exactly one record, otherwise `Ambiguous` with every candidate. **No `exchCode == "LX"` preference, and no `first()` fallback.**

- [ ] **Step 7: Test the adapter's pure part without a network**

Extract `fn outcome_for(records: &[FigiRecord], mic: Option<&str>) -> ResolveOutcome` and test it directly:

```rust
    #[test]
    fn a_venue_selects_one_of_several_listings() {
        let records = vec![
            FigiRecord { ticker: Some("VWCE".into()), name: Some("Vanguard".into()), exch_code: Some("GY".into()) },
            FigiRecord { ticker: Some("VWCE".into()), name: Some("Vanguard".into()), exch_code: Some("NA".into()) },
        ];
        assert_eq!(
            outcome_for(&records, Some("XETR")),
            ResolveOutcome::Resolved { provider_symbol: "VWCE.DE".into() },
        );
    }

    #[test]
    fn no_venue_and_several_listings_is_ambiguous() {
        let records = vec![/* the two above */];
        assert!(matches!(outcome_for(&records, None), ResolveOutcome::Ambiguous(_)));
    }

    #[test]
    fn a_venue_matching_nothing_is_ambiguous_not_a_first_row() {
        let records = vec![/* the two above */];
        assert!(matches!(outcome_for(&records, Some("XLON")), ResolveOutcome::Ambiguous(_)));
    }
```

The Yahoo suffix in `provider_symbol` (`VWCE.DE`) comes from a `mic_to_yahoo_suffix` table beside the OpenFIGI one — same file, same review, and the only place a provider dialect is spelled.

- [ ] **Step 8: Run, then commit**

Run: `cargo test --lib services::identity && cargo clippy --all-targets`
Expected: PASS, no new warning.

```bash
git add Cargo.toml src/services/identity.rs src/lib.rs
git commit -m "feat(identity): a resolution-only seam, its OpenFIGI adapter, and a fake

The trait resolves and nothing else: pricing keeps the socket seam test_provider.rs
already provides, because a trait mock there would bypass the URL building and
response parsing that actually failed.

The adapter batches (10 anonymous, 100 with a key) and gives 429 its own outcome.
lookup.rs today maps any non-2xx to None, so a rate-limited reimport becomes 300
'unknown symbol' answers - the inversion #92 removed, in the other direction."
```

---

### Task 4: Resolve before the connection, write inside the transaction

**Spec:** §5.1's injection paragraph, §7's import column, D3 (the human's pick writes `assets.exchange`).

**Files:**
- Modify: `backend_rust/src/services/assets.rs` (`insert_with_identity`)
- Modify: `backend_rust/src/api_routes/transactions.rs:28-48`
- Modify: `backend_rust/src/agent/staging.rs` (`apply_with_resolver`, pre-pass, `resolve_asset`)
- Modify: `backend_rust/src/lib.rs`, `backend_rust/src/main.rs`, `backend_rust/tests/common/mod.rs` (managed state)
- Test: `backend_rust/tests/write_seam_test.rs`, `backend_rust/tests/apply_test.rs`

**Interfaces:**
- Consumes: `IdentityResolver`, `ResolveOutcome` (Task 3); `normalise_mic` (Task 2).
- Produces: `pub async fn insert_with_identity(conn, portfolio_id, create, identity: Option<&Resolution>) -> Result<Asset, WriteError>`; `pub struct Resolution { pub provider: String, pub provider_symbol: String, pub source: &'static str }`; `apply_with_resolver(pool, user_id, handle, resolver)`.

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test]
async fn a_successful_resolution_writes_the_identity_row() {
    let (pool, user) = db_with_user("identity_row_written").await;
    let resolver = FakeResolver::new(vec![(
        vec!["IE00BK5BQT80"],
        ResolveOutcome::Resolved { provider_symbol: "VWCE.DE".into() },
    )]);
    let client = Client::tracked(build_rocket_with_identity(pool.clone(), user, resolver)).await.unwrap();

    let resp = client.post(format!("/api/portfolios/{port}/assets"))
        .header(ContentType::JSON)
        .body(r#"{"symbol":"VWCE","name":"Vanguard","asset_type":"ETF","currency":"EUR","isin":"IE00BK5BQT80","exchange":"XETR"}"#)
        .dispatch().await;
    assert_eq!(resp.status(), Status::Created);

    let row: (String, String, String) = sqlx::query_as(
        "SELECT provider, provider_symbol, source FROM asset_pricing_identity")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(row, ("openfigi".into(), "VWCE.DE".into(), "isin+venue".into()));
}

#[tokio::test]
async fn a_provider_outage_still_creates_the_asset_without_an_identity_row() {
    // §7's import column: a resolution failure is not a write failure. Without this, a
    // provider outage becomes a create outage on the CSV path.
    let (pool, user) = db_with_user("outage_still_creates").await;
    let resolver = FakeResolver::always(ResolveOutcome::ProviderDown);
    let client = Client::tracked(build_rocket_with_identity(pool.clone(), user, resolver)).await.unwrap();

    let resp = client.post(format!("/api/portfolios/{port}/assets"))
        .header(ContentType::JSON)
        .body(r#"{"symbol":"AAA","name":"A","asset_type":"STOCK","currency":"EUR","isin":"IE00BK5BQT80"}"#)
        .dispatch().await;
    assert_eq!(resp.status(), Status::Created, "the asset is created; only the cache is empty");

    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM asset_pricing_identity")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(n, 0);
}
```

- [ ] **Step 2: Run and watch them fail**

Run: `cargo test --test write_seam_test identity_row_written`
Expected: FAIL — `build_rocket_with_identity` does not exist.

- [ ] **Step 3: Add `insert_with_identity` and delegate**

In `src/services/assets.rs`:

```rust
/// A resolution the caller obtained *before* it acquired the connection.
///
/// Resolving here rather than inside would mean an HTTP call held across a transaction,
/// on a pool of five, behind a staged-apply lock — see `agent::staging::apply_with_resolver`.
pub struct Resolution {
    pub provider: String,
    pub provider_symbol: String,
    pub source: &'static str,
}

pub async fn insert(
    conn: &mut PgConnection,
    portfolio_id: i64,
    create: &AssetCreate,
) -> Result<Asset, WriteError> {
    insert_with_identity(conn, portfolio_id, create, None).await
}

pub async fn insert_with_identity(
    conn: &mut PgConnection,
    portfolio_id: i64,
    create: &AssetCreate,
    identity: Option<&Resolution>,
) -> Result<Asset, WriteError> {
    // ... the existing body, unchanged ...
    let asset = /* existing INSERT ... RETURNING * */;

    if let Some(id) = identity {
        sqlx::query(
            "INSERT INTO asset_pricing_identity (asset_id, provider, provider_symbol, source)
             VALUES ($1, $2, $3, $4)
             ON CONFLICT (asset_id, provider) DO UPDATE
               SET provider_symbol = EXCLUDED.provider_symbol,
                   source = EXCLUDED.source,
                   resolved_at = now()::date",
        )
        .bind(asset.id)
        .bind(&id.provider)
        .bind(&id.provider_symbol)
        .bind(id.source)
        .execute(&mut *conn)
        .await
        .map_err(|_| WriteError::Database)?;
    }
    Ok(asset)
}
```

`insert` keeps its signature, so the ten `write_seam_test` sites and `apply_test` compile unchanged.

- [ ] **Step 4: Give `create_asset` a transaction and a resolution**

`src/api_routes/transactions.rs`, replacing the acquire-and-insert block:

```rust
    // Resolve BEFORE the connection is taken: the resolver is a network call, and holding
    // a pooled connection across it would make a slow provider a slow database.
    let identity = resolve_for_create(&resolver, &asset).await;

    let mut tx = pool.inner().begin().await.map_err(|_| Status::InternalServerError)?;
    let res = crate::services::assets::insert_with_identity(
        &mut tx, portfolio_id, &asset, identity.as_ref(),
    ).await?;
    tx.commit().await.map_err(|_| Status::InternalServerError)?;
```

with

```rust
/// `None` when the resolver could not answer — §7: a resolution failure must not fail a
/// write. The asset is stored identity-less and §13.1 repairs it later.
async fn resolve_for_create(
    resolver: &std::sync::Arc<dyn crate::services::identity::IdentityResolver>,
    create: &crate::schemas::AssetCreate,
) -> Option<crate::services::assets::Resolution> {
    use crate::services::identity::{normalise_mic, ResolveOutcome, ResolveQuery};
    let isin = create.isin.trim().to_ascii_uppercase();
    if isin.is_empty() {
        return None;
    }
    let mic = normalise_mic(&create.exchange).ok().flatten();
    let outcome = resolver.resolve_many(&[ResolveQuery { isin: &isin, mic: mic.as_deref() }]).await;
    match outcome.into_iter().next()? {
        ResolveOutcome::Resolved { provider_symbol } => Some(crate::services::assets::Resolution {
            provider: resolver.provider().to_string(),
            provider_symbol,
            source: if mic.is_some() { "isin+venue" } else { "isin-unique" },
        }),
        _ => None,
    }
}
```

The handler gains `resolver: &State<std::sync::Arc<dyn IdentityResolver>>`; `_currency_service` stays as it is (it is already unused and out of scope).

- [ ] **Step 5: Thread the resolver through Rocket**

`src/lib.rs::build_rocket` gains a parameter, threaded like `backup_cfg` (the existing comment at `:266-269` explains why it is threaded rather than managed here), and `.manage(identity)` beside `.manage(pool)`.

`src/main.rs`: `let identity = std::sync::Arc::new(OpenFigiResolver::new(std::env::var("OPENFIGI_API_KEY").ok()));` and pass it.

`tests/common/mod.rs`: `rocket_with_service` gains `identity: Arc<dyn IdentityResolver>`; `build_rocket` passes `offline_identity_resolver()`; add `pub fn build_rocket_with_identity(pool, as_user, resolver: impl IdentityResolver + 'static)` that wraps it in an `Arc`.

- [ ] **Step 6: Run**

Run: `cargo test --test write_seam_test && cargo test --test transactions_test`
Expected: PASS.

- [ ] **Step 7: Add the staging pre-pass**

`src/agent/staging.rs`:

```rust
pub async fn apply(pool: &PgPool, user_id: i64, handle: &str) -> Result<Applied, ApplyError> {
    // Tests and the MCP path keep this signature; the route passes the real resolver.
    apply_with_resolver(pool, user_id, handle, &NoopResolver).await
}

/// Resolutions obtained before the transaction opens. Advisory: a missing entry means the
/// asset is written identity-less, never that the apply fails.
pub async fn apply_with_resolver(
    pool: &PgPool,
    user_id: i64,
    handle: &str,
    resolver: &dyn IdentityResolver,
) -> Result<Applied, ApplyError> {
    // Read the stored proposal WITHOUT a transaction, purely to resolve. The in-transaction
    // read below stays the authority for status and content; this one only decides what to
    // ask the provider. Resolving inside the transaction would hold the row lock, the
    // per-user advisory lock and one of five connections across N HTTP calls.
    let resolutions = pre_resolve(pool, user_id, handle, resolver).await;
    // ... existing body, with `resolutions` threaded into `resolve_asset` ...
}

async fn pre_resolve(
    pool: &PgPool, user_id: i64, handle: &str, resolver: &dyn IdentityResolver,
) -> HashMap<(String, Option<String>), Resolution> { /* read payload, batch by isin, resolve */ }
```

`resolve_asset` gains `resolutions: &HashMap<(String, Option<String>), Resolution>` and passes the match into `insert_with_identity`; a miss is `None`.

- [ ] **Step 8: Run the staging suite**

Run: `cargo test --test apply_test && cargo test --test staging_test`
Expected: PASS with no test edits — `apply` keeps its signature.

- [ ] **Step 9: Commit**

```bash
git add src/services/assets.rs src/api_routes/transactions.rs src/agent/staging.rs src/lib.rs src/main.rs tests/common/mod.rs tests/write_seam_test.rs
git commit -m "feat(identity): resolve before the connection, write inside the transaction

create_asset had no transaction at all (pool.acquire, then insert), so 'the same
transaction as the asset row' required begin/commit and a commit-failure mapping.

Staging resolves in a pre-pass before pool.begin(): it already holds a FOR UPDATE and
a per-user advisory lock on a five-connection pool, and N HTTP calls inside that is
how a long apply 503s a human.

insert keeps its signature by delegating to insert_with_identity, so the ten test
call sites do not change."
```

---

### Task 5: One OpenFIGI client

**Spec:** §5.1's last paragraph.

**Files:**
- Modify: `backend_rust/src/api_routes/lookup.rs:57-137`
- Test: `backend_rust/src/api_routes/lookup.rs` (`mod tests`)

**Interfaces:**
- Consumes: `IdentityResolver`, `ResolveOutcome`.
- Produces: `resolve_isin(isin_upper, resolver)` — a signature change; callers are `lookup_isin` and `agent/tools.rs:758`.

- [ ] **Step 1: Write the failing test**

```rust
    #[tokio::test]
    async fn the_route_and_the_resolver_agree_on_an_ambiguous_isin() {
        // O8 is unanswered, so the route keeps today's 404 — but it must reach that answer
        // through the resolver, not through its own client with its own pick rule.
        let r = FakeResolver::new(vec![(
            vec!["IE00BK5BQT80"],
            ResolveOutcome::Ambiguous(vec![Candidate { provider_symbol: "VWCE.DE".into(), exch_code: "GY".into(), name: "Vanguard".into() }]),
        )]);
        assert!(resolve_isin("IE00BK5BQT80", &r).await.is_none());
    }

    #[tokio::test]
    async fn a_resolved_isin_keeps_the_route_shape() {
        let r = FakeResolver::new(vec![(
            vec!["US0378331005"],
            ResolveOutcome::Resolved { provider_symbol: "AAPL".into() },
        )]);
        let out = resolve_isin("US0378331005", &r).await.expect("resolved");
        assert_eq!(out.symbol, "AAPL");
    }
```

- [ ] **Step 2: Run and watch it fail**

Run: `cargo test --lib api_routes::lookup`
Expected: FAIL — `resolve_isin` takes one argument.

- [ ] **Step 3: Rewrite `resolve_isin` over the resolver and delete the second client**

```rust
/// The route and the agent's `lookup_asset` tool share this, so they cannot disagree about
/// the provider order. Since 1a it also means one HTTP client: `openfigi_lookup`'s
/// hand-rolled one (one job per request, any non-2xx → `None`, `exchCode == "LX"` pick) is
/// gone, and the resolver owns batching, the 429 rule and the no-guess rule.
pub async fn resolve_isin(
    isin_upper: &str,
    resolver: &dyn IdentityResolver,
) -> Option<AssetLookupResult> {
    let outcome = resolver
        .resolve_many(&[ResolveQuery { isin: isin_upper, mic: None }])
        .await
        .into_iter()
        .next()?;
    match outcome {
        ResolveOutcome::Resolved { provider_symbol } => Some(AssetLookupResult {
            symbol: provider_symbol,
            name: isin_upper.to_string(),   // the resolver does not return a display name in 1a
            asset_type: "STOCK".to_string(),
        }),
        // O8 is open: `Ambiguous` and `NoUniversalId` keep today's 404 until the route's
        // body has a field for candidates. The *client* is shared either way.
        _ => None,
    }
}
```

`lookup_isin` gains `resolver: &State<Arc<dyn IdentityResolver>>` and passes it. `agent/tools.rs:758` passes the same state.

**Note the regression this step must not cause:** `AssetLookupResult.name` used to be OpenFIGI's `name`. The resolver's `Resolved` carries only `provider_symbol` (D7 kept currency out; the name went with it). If the route's name matters to the UI, carry `name` in `ResolveOutcome::Resolved` — decide here and record it, rather than shipping `isin_upper` as a name by accident.

- [ ] **Step 4: Run the route and agent tests**

Run: `cargo test --lib api_routes::lookup && cargo test --test agent_test`
Expected: PASS. If `agent_test` asserts the lookup body, update that assertion with the decision from Step 3.

- [ ] **Step 5: Commit**

```bash
git add src/api_routes/lookup.rs src/api_routes/mod.rs src/agent/tools.rs
git commit -m "refactor(lookup): the route uses the resolver, so there is one OpenFIGI client

Two clients for one provider is how the pick rules drift apart: lookup.rs had its own
one-job-per-request POST, its own all-non-2xx-to-None rule and its own exchCode==LX
preference. It now delegates, and O8's unanswered question is only about what the
route's body says for Ambiguous - not about which client asks."
```

---

### Task 6: Bundle `v2`, with `v1` frozen

**Spec:** D10, §9's 1a tests, `docs/backup-schema/README.md`.

**Files:**
- Modify: `backend_rust/src/backup/mod.rs` (field, versions, tests)
- Modify: `backend_rust/src/backup/schema.rs` (freeze v1, generate v2)
- Modify: `backend_rust/src/backup/export.rs`, `restore.rs`
- Create: `docs/backup-schema/v2.json`
- Modify: `docs/backup-schema/README.md`
- Modify: `.github/workflows/ci.yml:244-252`
- Test: `backend_rust/tests/backup_test.rs`

**Interfaces:**
- Produces: `BundleAsset.exchange: Option<String>`; `CURRENT_SCHEMA_VERSION = 2`; `ACCEPTED_VERSIONS = &[1, 2]`; `upgrade_to_current(value: serde_json::Value, from: i64) -> serde_json::Value`.

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test]
async fn a_venue_round_trips_through_export_and_restore() {
    // D10: today BundleAsset has no exchange and additionalProperties is false, so a restore
    // drops every venue silently.
    let (pool, user) = db_with_user("venue_round_trip").await;
    let port = seed_portfolio(&pool, user, "Venue", "EUR").await;
    let asset = seed_asset_currency(&pool, port, "VWCE", "Vanguard", "EUR").await;
    sqlx::query("UPDATE assets SET isin = 'IE00BK5BQT80', exchange = 'XETR' WHERE id = $1")
        .bind(asset).execute(&pool).await.unwrap();

    let bundle = export_bundle(&pool, user, true).await.unwrap();
    let json = serde_json::to_value(&bundle).unwrap();
    assert_eq!(json["schema_version"], 2);
    assert_eq!(json["portfolios"][0]["assets"][0]["exchange"], "XETR");
}

#[test]
fn a_v1_bundle_still_parses_and_keeps_its_venues_null() {
    let v1 = r#"{"format":"portfolio-prism-backup","schema_version":1,"created_at":"2026-01-01T00:00:00Z",
                 "portfolios":[{"ref":"p1","name":"P","base_currency":"EUR","assets":[
                   {"ref":"a1","symbol":"AAA","name":"A","asset_type":"STOCK","currency":"EUR","transactions":[]}]}],
                 "prices":[]}"#;
    let parsed = parse_and_validate(v1.as_bytes()).expect("a v1 bundle must still restore");
    assert_eq!(parsed.schema_version, 2, "the upgrader runs and reports the current version");
    assert_eq!(parsed.portfolios[0].assets[0].exchange, None);
}

#[test]
fn a_v3_bundle_is_refused_naming_the_accepted_set() {
    // This test used to set 2 and assert refusal; 2 is accepted now, so it must move.
    let mut b = bundle(vec![port("p1", vec![])]);
    b.schema_version = 3;
    let raw = serde_json::to_vec(&b).unwrap();
    assert!(matches!(parse_and_validate(&raw), Err(BundleError::UnsupportedVersion { found: 3 })));
}
```

- [ ] **Step 2: Run and watch them fail**

Run: `cargo test --test backup_test venue_round_trip && cargo test --lib backup::`
Expected: FAIL — no `exchange` field; `a_newer_schema_version_is_refused…` now fails because 2 is still refused but the test sets 2.

- [ ] **Step 3: Add the field and the versions**

`BundleAsset` gains:

```rust
    /// ISO 10383 MIC, uppercase. `v2` added it: a venue that does not survive a bundle is
    /// not an identity, and a bundle is this app's documented recovery path.
    pub exchange: Option<String>,
```

`mod.rs`: `CURRENT_SCHEMA_VERSION = 2`, `ACCEPTED_VERSIONS = &[1, 2]`, rename
`accepted_versions_are_exactly_v1` → `accepted_versions_are_exactly_v1_and_v2`, and rewrite
`a_newer_schema_version_is_refused_naming_the_accepted_set` to use `3` (Step 1's third test).

Add the dispatch beside the parser:

```rust
/// The upgrade seam. A `v1` bundle deserialises into the current structs unchanged, because
/// `exchange` is nullable — but the dispatch must exist and be called, or the first real
/// upgrade has nowhere to go (`restore.rs:207` says exactly this).
fn upgrade_to_current(mut value: serde_json::Value, from: i64) -> serde_json::Value {
    if from < 2 {
        // v1 -> v2: nothing to move. The venue did not exist, so it stays null.
        value["schema_version"] = serde_json::json!(2);
    }
    value
}
```

Call it in `parse_and_validate` after the version check, before deserialising.

- [ ] **Step 4: Emit and restore the venue**

`export.rs::assets_for`: add `exchange: a.exchange.clone()` to the `BundleAsset` literal.
`restore.rs`'s asset `INSERT` (`:325`): add the column and bind `asset.exchange.as_deref()`,
**normalised through `normalise_mic` first** — a hand-edited bundle with `"xetr"` must not
reach the CHECK as a 500. `collect()` gains the rule so the bundle is refused before the
insert:

```rust
        if let Some(mic) = &a.exchange {
            if !crate::services::identity::validate_mic(&mic.to_ascii_uppercase()) {
                return Err(format!("asset {}: '{}' is not an ISO 10383 MIC", a.bundle_ref, mic));
            }
        }
```

- [ ] **Step 5: Freeze `v1` and generate `v2`**

`schema.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    /// `v1.json` is history. It is no longer generated: `document_json()` renders the
    /// *current* structs, and after `v2` that is a different shape. The pin is a hash, taken
    /// at the commit where the byte-equality test was still green — so the freeze happened
    /// at a verified point rather than a hopeful one. Do not regenerate this file.
    #[test]
    fn the_frozen_v1_schema_is_unchanged() {
        const SHA256_V1: &str = "REPLACE_AT_FREEZE";
        let digest = ring::digest::digest(&ring::digest::SHA256, include_bytes!("../../../docs/backup-schema/v1.json").as_slice());
        let hex: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, SHA256_V1, "docs/backup-schema/v1.json is a released artifact: do not edit it");
    }

    #[test]
    fn the_current_schema_is_byte_identical_to_this_builds_output() {
        assert_eq!(
            include_str!("../../../docs/backup-schema/v2.json"),
            format!("{}\n", document_json()),
            "docs/backup-schema/v2.json has drifted; regenerate it with \
             `cargo run --bin backend_rust -- --print-backup-schema > ../docs/backup-schema/v2.json`"
        );
    }
}
```

Compute the hash once (`sha256sum docs/backup-schema/v1.json`) **before** touching the struct,
paste it as `SHA256_V1`, and never change it again.

- [ ] **Step 6: Generate `v2.json`, update CI and the README**

```bash
cd backend_rust && cargo run --bin backend_rust -- --print-backup-schema > ../docs/backup-schema/v2.json
```
`ci.yml:250` and the diff target become `v2.json`. `docs/backup-schema/README.md` gains a
`### v2 — v2.json` register entry (what changed: one nullable `exchange`; what a `v1` bundle
means now: same, with no venue), amends the invariant sentence to *"byte-identical for the
current version, hash-pinned for released ones"*, and updates the Regenerating block to name
`v2.json`.

- [ ] **Step 7: Run the backup suite**

Run: `cargo test --test backup_test && cargo test --test backup_detail_test && cargo test --lib backup::`
Expected: PASS.

- [ ] **Step 8: Commit**

```bash
git add src/backup/ tests/backup_test.rs ../docs/backup-schema/ ../.github/workflows/ci.yml
git commit -m "feat(backup): v2 carries the venue, and v1 is frozen by hash

BundleAsset sets additionalProperties:false, so a restore dropped every venue silently -
and a bundle is this app's documented recovery path.

v1.json stops being generated: it is a released artifact, so it is pinned by SHA-256 at
the commit where its byte-equality test was still green. A version argument with a frozen
v1 struct mirror was rejected because it reintroduces a regeneration path for a file the
policy forbids regenerating."
```

---

### Task 7: The repair command

**Spec:** §13.1, O6.

**Files:**
- Modify: `backend_rust/src/main.rs` (flag)
- Create: `backend_rust/src/repair.rs` (or `src/bin/`-free module called from `main`)
- Test: `backend_rust/tests/repair_test.rs`

**Interfaces:**
- Consumes: `IdentityResolver`, `ResolveOutcome`, `normalise_mic`.
- Produces: `pub async fn reresolve_identity(pool: &PgPool, resolver: &dyn IdentityResolver, apply: bool) -> RepairReport`; `RepairReport { resolved: usize, ambiguous: usize, unknown: usize, down: usize, rate_limited: usize, no_isin: usize }`.

- [ ] **Step 1: Write the failing tests**

```rust
#[tokio::test]
async fn a_dry_run_writes_nothing() {
    let (pool, user) = db_with_user("repair_dry_run").await;
    let (port, asset) = seed_with_isin(&pool, user, "VWCE", "IE00BK5BQT80").await;
    let resolver = FakeResolver::new(vec![(
        vec!["IE00BK5BQT80"], ResolveOutcome::Resolved { provider_symbol: "VWCE.DE".into() },
    )]);

    let report = reresolve_identity(&pool, &resolver, false).await;
    assert_eq!(report.resolved, 1);
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM asset_pricing_identity").fetch_one(&pool).await.unwrap();
    assert_eq!(n, 0, "a dry run writes nothing");
}

#[tokio::test]
async fn apply_writes_only_resolved_rows_and_leaves_ambiguous_alone() {
    let (pool, user) = db_with_user("repair_apply").await;
    let (_, resolved) = seed_with_isin(&pool, user, "AAA", "US0378331005").await;
    let (_, ambiguous) = seed_with_isin(&pool, user, "BBB", "IE00BK5BQT80").await;
    let resolver = FakeResolver::new(vec![
        (vec!["US0378331005"], ResolveOutcome::Resolved { provider_symbol: "AAPL".into() }),
        (vec!["IE00BK5BQT80"], ResolveOutcome::Ambiguous(vec![Candidate { provider_symbol: "VWCE.DE".into(), exch_code: "GY".into(), name: "V".into() }])),
    ]);

    let report = reresolve_identity(&pool, &resolver, true).await;
    assert_eq!((report.resolved, report.ambiguous), (1, 1));

    let ids: Vec<i64> = sqlx::query_scalar("SELECT asset_id FROM asset_pricing_identity").fetch_all(&pool).await.unwrap();
    assert_eq!(ids, vec![resolved], "the ambiguous row is a human decision, not a guess");
    assert!(!ids.contains(&ambiguous));
}

#[tokio::test]
async fn a_second_apply_changes_nothing() {
    let (pool, user) = db_with_user("repair_idempotent").await;
    seed_with_isin(&pool, user, "AAA", "US0378331005").await;
    let resolver = FakeResolver::new(vec![(vec!["US0378331005"], ResolveOutcome::Resolved { provider_symbol: "AAPL".into() })]);

    reresolve_identity(&pool, &resolver, true).await;
    let before: (String, chrono::NaiveDate) = sqlx::query_as("SELECT provider_symbol, resolved_at FROM asset_pricing_identity").fetch_one(&pool).await.unwrap();
    let report = reresolve_identity(&pool, &resolver, true).await;
    let after: (String, chrono::NaiveDate) = sqlx::query_as("SELECT provider_symbol, resolved_at FROM asset_pricing_identity").fetch_one(&pool).await.unwrap();
    assert_eq!(report.resolved, 0, "a row already present is not re-resolved");
    assert_eq!(before, after);
}

#[tokio::test]
async fn it_reports_assets_it_cannot_repair_at_all() {
    // The CSV-imported population: no ISIN, so no resolver can help and §5.4's label
    // fallback is what keeps them pricing. The count is the operator's only signal.
    let (pool, user) = db_with_user("repair_no_isin").await;
    let (port, _) = seed_with_isin(&pool, user, "CCC", "").await;
    let resolver = FakeResolver::always(ResolveOutcome::ProviderDown);
    let report = reresolve_identity(&pool, &resolver, false).await;
    assert_eq!(report.no_isin, 1);
}
```

- [ ] **Step 2: Run and watch it fail**

Run: `cargo test --test repair_test`
Expected: FAIL — `reresolve_identity` does not exist.

- [ ] **Step 3: Implement it**

`src/repair.rs`:

```rust
//! One-shot repair for rows that predate the resolver (§13.1).
//!
//! Resolution happens on write, so every existing asset is unresolved; and the documented
//! recovery path (a bundle) reproduces the same unresolved row, because identity is
//! deliberately not in the bundle. Without this, 1a only helps rows created after it.

pub struct RepairReport {
    pub resolved: usize,
    pub ambiguous: usize,
    pub unknown: usize,
    pub down: usize,
    pub rate_limited: usize,
    pub no_isin: usize,
}

pub async fn reresolve_identity(
    pool: &PgPool,
    resolver: &dyn IdentityResolver,
    apply: bool,
) -> RepairReport {
    // Only rows with no identity row: a row already present is a resolution somebody
    // made, and re-resolving it is O9's question, not this command's.
    let rows: Vec<(i64, String, String, Option<String>)> = sqlx::query_as(
        "SELECT a.id, a.symbol, a.isin, a.exchange FROM assets a
          WHERE a.isin IS NOT NULL
            AND NOT EXISTS (SELECT 1 FROM asset_pricing_identity i WHERE i.asset_id = a.id)
          ORDER BY a.id",
    ).fetch_all(pool).await.unwrap_or_default();

    let no_isin: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM assets a
          WHERE (a.isin IS NULL OR a.isin = '')
            AND NOT EXISTS (SELECT 1 FROM asset_pricing_identity i WHERE i.asset_id = a.id)",
    ).fetch_one(pool).await.unwrap_or(0);

    // Batch by the adapter's size (§5.3), then write only what resolved, in one transaction
    // per batch: a mid-run 429 skips that batch and does not roll back items that resolved.
    // ... chunk, resolve_many, print each row, and when `apply` write `Resolved` only ...
}
```

Printing is the dry run's whole product: `println!("{symbol:12} {isin:14} {exchange:6} {outcome}")`, with `Ambiguous`'s candidates listed beneath.

- [ ] **Step 4: Add the flag**

`src/main.rs`, following `print_backup_schema_requested`'s pattern:

```rust
/// Repair identity for rows that predate the resolver, then exit. Dry run unless
/// `--apply` is also present. Exits before configuration for the same reason the print
/// flags do: an operator running this on a pod has `DATABASE_URL` and no OIDC.
fn reresolve_requested() -> bool {
    std::env::args().any(|a| a == "--reresolve-identity")
}
```

Wire it in `main` before configuration: build the pool from `DATABASE_URL`, build the
resolver from `OPENFIGI_API_KEY`, run, print the report, exit non-zero only on a database
error (an unresolved row is not a failure).

- [ ] **Step 5: Run**

Run: `cargo test --test repair_test && cargo run --bin backend_rust -- --reresolve-identity --help 2>&1 | head -3`
Expected: tests PASS; the flag prints usage and exits 0 without OIDC configured.

- [ ] **Step 6: Commit**

```bash
git add src/repair.rs src/lib.rs src/main.rs tests/repair_test.rs
git commit -m "feat(repair): a dry-run-by-default command for rows that predate the resolver

Resolution happens on write and the bundle carries no identity, so every existing asset
would stay unresolved and a restore would reproduce that. Ambiguous rows are printed and
left alone: a script that guesses is the thing this design removes."
```

---

### Task 8: Gates, artifacts, and the live check

**No commit; this is the gate run.**

- [ ] **Step 1: Database**

```bash
cd backend_rust && nix-shell -p postgresql_18 --run 'bash scripts/dev-db.sh'
```
Export the `DATABASE_URL` it prints.

- [ ] **Step 2: All eleven gates, in order**

```bash
cd backend_rust
sqlx migrate run --no-dotenv
cargo sqlx prepare --check -- --all-targets
cargo test
bash scripts/check_access_gate.sh
bash scripts/check_pricing_seam.sh
bash scripts/check_backup_portability.sh
bash scripts/check_upload_path.sh
bash scripts/check_migrations.sh
bash scripts/check_sqlx_cache.sh
cargo clippy --all-targets
cargo build --release
```
Expected: all pass. `check_pricing_seam.sh` must now also catch `OpenFigiResolver::new` outside `main.rs` — if it does not, extend it in Task 3 and re-run.

- [ ] **Step 3: Artifacts are current**

```bash
cd backend_rust && cargo run --bin backend_rust -- --print-openapi > ../docs/openapi/openapi.json
cargo run --bin backend_rust -- --print-backup-schema > ../docs/backup-schema/v2.json
cd ../frontend && npm run generate-types
cd .. && git diff --exit-code docs/ frontend/src/types/api.d.ts
```
Expected: no diff (everything regenerated in the tasks above).

- [ ] **Step 4: Prove the slice changed no read path**

```bash
git diff --stat $(git merge-base origin/main HEAD)..HEAD -- backend_rust/src/api_routes/analytics.rs backend_rust/src/engines/stats_engine.rs backend_rust/src/engines/tax_engine.rs backend_rust/src/services/currency_service.rs
```
Expected: empty. If any of those files changed, the slice drifted into 1b — move the change.

- [ ] **Step 5: Hand over the live confirmation (do not claim 1a is done without it)**

After deploy, on titan: `--reresolve-identity` (dry run), read the report, then `--apply`, then re-run it. Expect `resolved` to fall to 0 on the second run, and `no_isin` to equal the CSV-imported population — that number is the operator's measure of how much §5.4's fallback is carrying.

---

## Self-Review

**Spec coverage.** §4 → Task 1. D1/§5.2 → Task 2. §5.1/§5.2/§5.3/§7 → Task 3. §5.1's injection → Task 4. §5.1's one-client rule → Task 5. D10/§9's bundle tests → Task 6. §13.1/O6 → Task 7. §9's gate block and §10 → Task 8. Not covered, by design: §5.4's call sites, the gate, and the `stats_engine` translation map are **1b**.

**Placeholders.** None. Two values the implementer must compute rather than copy: `SHA256_V1` (Task 6, from `sha256sum` before the struct changes) and the `check_migrations.sh` header counts (Task 1, from the script's own output). Both are stated as computations, not left blank.

**Type consistency.** `Resolution` is defined in Task 4 and consumed by Tasks 4 and 7. `ResolveOutcome::Resolved { provider_symbol }` carries no currency anywhere (D7). `insert_with_identity`'s `Option<&Resolution>` matches `insert`'s delegation. `normalise_mic` returns `Result<Option<String>, MicError>` and is used by Task 2 (write path), Task 4 (resolve) and Task 6 (`collect()`).

**Review Focus coverage.** 1 → Task 2 (lowercase/unknown MIC). 2 → Task 2 (two listings, duplicate, two null venues). 3 → Task 4 (outage still creates). 4 → Task 6 (round trip, v1 through the upgrader). 5 → Task 7 (dry run, apply, idempotent, no-ISIN count).

**One thing this plan deliberately does not decide**, because the spec left it open and it is a UI question: whether `ResolveOutcome::Resolved` should also carry a display `name` for the lookup route (Task 5, Step 3). The route returns `name` today from OpenFIGI; the resolver does not carry it. The implementer must decide it there and record the decision, rather than shipping `isin_upper` as a name by accident.
