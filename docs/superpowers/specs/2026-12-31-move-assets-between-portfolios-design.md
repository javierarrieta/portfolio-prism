# Move assets between portfolios

- **Date:** 2026-12-31
- **Status:** Written spec for review; implementation has not started.
- **Scope:** same-user, full-asset transfers; collision merges; immutable transaction provenance; backup format v3.

## 1. Problem

A user needs to move a complete asset and its transaction history from one of their portfolios to another. The destination may already contain the same asset. The move must not split quantities, select individual transactions, or create a tax event.

Tax reports also need to show where each transaction or lot originally came from. After a move or merge, the transaction's current asset portfolio and its provenance portfolio can be different.

## 2. Decisions

| ID | Decision |
| --- | --- |
| D1 | Both portfolios must belong to the same signed-in user. Cross-user transfers are not supported. |
| D2 | One request moves one complete asset. Partial quantities and individual transaction selection are not supported. |
| D3 | Without a collision, reparent the existing asset row. With a collision, merge transaction histories under the chosen surviving asset. |
| D4 | Destination wins by default: the destination asset's ID and descriptive fields survive. The user may choose the source asset instead. |
| D5 | Cross-currency portfolio moves are allowed. Transactions are not rewritten; subsequent reports use the destination portfolio's base currency and existing dated-FX logic. Collision merges additionally require matching asset currencies (§5.1). |
| D6 | Every transaction has an immutable `provenance_portfolio_id`. Existing rows are backfilled from the asset's current portfolio; ordinary new transactions automatically use the asset's current portfolio at creation. |
| D7 | An identical split recorded on both colliding assets is retained as one row under the surviving asset. The surviving row's original provenance is kept; the losing duplicate row and its provenance are removed. |
| D8 | Deleting a portfolio is refused while any transaction references it as provenance. The response must explain the reason and count. |
| D9 | Backup v3 stores provenance as a bundle-local portfolio reference, mapped to newly allocated portfolio IDs on restore. Export refuses a selection that does not include every referenced provenance portfolio. |

## 3. Current constraints

- `assets.portfolio_id` is the asset's current portfolio. `transactions.asset_id` is the only current link from a transaction to a portfolio.
- `uq_assets_portfolio_symbol` enforces uniqueness on `(portfolio_id, upper(symbol))`.
- `uq_split_asset_date` permits at most one `SPLIT` per asset per UTC calendar day, where a split row is matched by `upper(btrim(type)) = 'SPLIT'`.
- `asset_prices`, `asset_pricing_identity`, and `split_sync` are keyed by `asset_id`. The first two cascade when an asset is deleted; `split_sync` must be deleted explicitly first.
- ISIN is not unique in the database, so multiple destination matches must be refused.
- Backup bundles currently use bundle-local portfolio and asset references, not database IDs. Restore allocates new portfolio IDs.
- Tax and performance reports derive the base currency from the portfolio that currently owns the asset.

## 4. Transfer behavior

- The source and destination must be different portfolios owned by the caller.
- A request moves one whole asset and all of its transaction history. There is no partial-asset or transaction-selection mode.
- Without a destination collision, update the source asset's `portfolio_id`. Its asset ID, transaction IDs, values, dates, provenance, pricing identity, prices, and split-sync state remain attached to that asset.
- With a collision, combine the histories under the chosen surviving asset. The losing asset row is removed after its transactions have been handled.
- The operation is atomic: either the complete reparent or merge commits, or nothing changes.
- A move is not a BUY, SELL, or SPLIT. For every retained transaction, it does not change quantities, prices, fees, dates, or provenance; the duplicate-split removal in §5.3 is the only exception.

## 5. Collision and merge rules

### 5.1 Finding a collision

Normalize symbols with the existing uppercase rule, ISINs with the existing uppercase rule, and venues with the existing MIC normalization. If any asset considered by collision detection has a stored `exchange` that is non-null and not in the known MIC table, refuse the move with `409`; such a value is never treated as absent or as a known venue.

A destination asset is a collision candidate when it has the same uppercased symbol, or the same normalized ISIN and the venues are not two different known MICs (the venues match or at least one is missing).

If more than one destination asset is a candidate, refuse as ambiguous.

For a single candidate:

- Venues must be identical after normalization, including both being absent. If exactly one venue is present, refuse as ambiguous. Different known venues are not merged; if the symbols also match, the symbol candidate is refused because the venues are incompatible.
- If both ISINs are present, they must match. If only one ISIN is present, refuse as ambiguous. If both ISINs are absent, the uppercased symbol must match.
- If the same symbol has different non-empty ISINs or incompatible venues, refuse rather than combining different instruments.
- For a merge, normalized asset currency codes must match. Different asset currencies refuse as conflicting: the survivor's currency cannot safely reinterpret the losing asset's transaction values without rewriting them.
- For a merge, when both assets have a stored identity row, their resolved `provider_symbol`s must be identical. Different provider symbols refuse as ambiguous, because the surviving identity is retained and a later sync cannot be guaranteed to cover both histories. When either asset has no identity row the check is skipped: the raw asset label is not in the provider dialect (stored symbols carry a venue suffix, e.g. `VWCE.DE`), so comparing it against a resolved symbol would refuse valid merges. This check uses stored identity state and makes no provider call. Read that state inside the move transaction; a database read failure aborts the move.

Thus a same-ISIN pair with exactly one missing venue is a candidate and is refused as ambiguous, even when the symbols differ. Different known venues with different symbols are not ISIN candidates and remain distinct assets; if the symbols also match, the symbol candidate is refused.

### 5.2 Surviving asset

- **Destination survivor (default):** the destination asset keeps its ID and descriptive fields. The source asset's transactions are handled under the destination asset, then the source asset is deleted.
- **Source survivor (optional):** the source asset keeps its ID and descriptive fields. Handle the destination asset's transactions under the source asset, delete the destination asset, and only then reparent the source asset to the destination.
- On a simple reparent, retain the asset's cached prices, pricing identity, and split-sync state.
- On a merge, retain the survivor's cached prices and pricing identity, but delete both split-sync rows: delete the losing asset's row before deleting that asset, and delete the survivor's row so the next sync covers the combined history. Split-sync state is a throttle cache, not tax history.
- The survivor's descriptive fields, including its asset `currency`, survive. No transaction currency or value is rewritten; FX uses the surviving asset's currency and the destination portfolio's base currency. Since a merge requires matching asset currencies, this does not reinterpret the losing asset's currency.
- No pricing-provider call is made during a move or merge.

### 5.3 Transactions and splits

- Every BUY and SELL row from the losing asset is reassigned to the survivor with its ID, type, quantity, price, fee, date, and provenance unchanged.
- A non-duplicate SPLIT (identified by `upper(btrim(type)) = 'SPLIT'`, the same predicate as `uq_split_asset_date`) from the losing asset is reassigned in the same way.
- Two split rows (both matching `upper(btrim(type)) = 'SPLIT'`) are duplicates only when they have the same UTC timestamp, equal numeric quantity and price values (the two split-ratio components), and equal numeric fees. Compare numbers, not their text spellings. This deliberately requires the same timestamp: choosing one of two different same-day timestamps can change same-day lot ordering. Provenance does not make two identical split events distinct.
- For a duplicate pair, keep the surviving asset's split row and its original provenance. Remove the losing duplicate row and its provenance. This is the explicit exception to retaining every transaction row.
- If only one asset has a split on a day, that row moves with its original provenance.
- If same-day split rows are not exact duplicates under the rule above, including when their timestamps differ, refuse the merge rather than guessing which event or ordering to use.

## 6. Provenance

### 6.1 Storage and write rules

Add `transactions.provenance_portfolio_id` as a `BIGINT` column. The migration adds it nullable, backfills it, then sets it `NOT NULL` and adds an index and an `ON DELETE RESTRICT` foreign key to `portfolios(id)`. `ON DELETE RESTRICT` is deliberate: the constraint is not deferrable, it refuses immediately, and the route precheck plus constraint-name mapping in §11 provides the client-facing error. The exact foreign-key inventory test in §14 must be updated for the new constraint.

The migration backfills each existing transaction from its asset's current `portfolio_id`. The backfill does not rewrite the asset, transaction values, or provenance of any other row.

For non-restore writes, including HTTP transaction creation, staged import, and split synchronization, derive provenance from the asset's current portfolio inside the write path; because the provenance portfolio is the asset's current portfolio, its owner matches the asset's owner by construction. Clients do not supply or edit provenance. Provenance is immutable after creation. In backup validation, only check that `provenance_portfolio_ref` names a `BundlePortfolio` ref in the same bundle; every restored portfolio is inserted for the restoring user, so same-user provenance holds structurally.

A move or merge never rewrites `provenance_portfolio_id`. In particular, reassigned BUY and SELL rows retain the portfolio where they originally came from even when their `asset_id` changes.

### 6.2 Display

The provenance ID is authoritative and immutable. The displayed name is looked up from `portfolios` at read time; it is not a snapshot and may change if the portfolio is renamed.

Transaction payloads include `provenance_portfolio_id` and `provenance_portfolio_name`. Tax-lot and lot-match payloads carry buy provenance as `buy_provenance_portfolio_id` and `buy_provenance_portfolio_name`; sell breakdowns carry sell provenance as `sell_provenance_portfolio_id` and `sell_provenance_portfolio_name`. Single-sell P&L responses carry sell provenance on the response and buy provenance on each match. Report rows carry both buy and sell ID/name pairs under those same field names, with nulls when the corresponding transaction is absent.

Provenance must be propagated from the source transaction rows into tax lots, matches, and report rows, directly or through transaction-ID joins; it must never be inferred from the asset's current portfolio. The transaction ledger and tax-report views show these ID/name pairs. Report CSV includes `buy_provenance_portfolio_id`, `buy_provenance_portfolio_name`, `sell_provenance_portfolio_id`, and `sell_provenance_portfolio_name`, with empty cells when no corresponding transaction exists.

## 7. Move API and database flow

### 7.1 Endpoint

```http
POST /api/portfolios/{source_portfolio_id}/assets/{asset_id}/move
```

```json
{
  "destination_portfolio_id": 2,
  "collision_survivor": "destination"
}
```

`collision_survivor` is optional and defaults to `"destination"`; `"source"` is also accepted. It is used only when a collision exists. Without a collision, the source asset survives regardless of the field.

The request contains no asset fields, quantities, or transaction IDs. All portfolio, asset, transaction, and provenance IDs are `i64` throughout; do not narrow them.

A successful `200` response contains:

- `source_portfolio_id`
- `destination_portfolio_id`
- `surviving_asset_id`
- `merged` (`true` for a collision merge, `false` for a reparent)
- `transactions_reassigned`: the number of losing-asset transaction rows whose `asset_id` changed during a merge; zero for a simple reparent
- `duplicate_splits_removed`: the number of duplicate split rows removed

Every error response returned by the move handler, including access-layer `404`s mapped by the handler, uses the existing `ApiError` JSON shape `{ "error": "<stable_code>", "detail": "...", "transactions"?: N }` (the same shape as asset delete). Define stable codes that distinguish invalid body or `collision_survivor` (`422`), same portfolio after authorization (`400`), missing or inaccessible source/destination (`404`), ambiguous or conflicting identity, split conflict, or changed collision set/concurrent unsafe change (`409`), retryable lock/interruption (`503`), and other database failure (`500`). Document every error response in OpenAPI. Malformed JSON must produce this body through an explicit body guard like `DeleteBody` or a 422 catcher, not Rocket's default `Json<T>` rejection. Because the `503` response must carry both an `ApiError` body and `Retry-After: 2`, the route needs a header-carrying private-field `Responder` like `BackupError`; Rocket's `(Status, Json<...>)` tuple cannot carry headers.

### 7.2 Transaction flow

1. Use `AuthedUser`, `require_asset_in` for the source asset/path, and `require` for the destination, all at `Access::Owner`. Missing or inaccessible resources return `404`.
2. Begin one Postgres transaction.
3. Lock the source and destination portfolio rows in ascending portfolio-ID order, then lock every asset row in those two portfolios in ascending asset-ID order. Use the same order for every move so opposite-direction moves cannot deadlock; concurrent transaction inserts (which take foreign-key row locks) and replace restore may still contend and surface as the retryable `503` in §8. Locking every asset in both portfolios also blocks transaction creation on unrelated holdings in those portfolios until the move commits; those writers wait until commit, and a blocked write that hits the statement or pool-acquire timeout fails under its existing route mapping (today `500` for `create_transaction`; only the move route and backup routes map those timeouts to retryable `503` unless their write paths are explicitly extended).
4. Re-read the assets after locking. Revalidate ownership, the source asset's portfolio, and the collision set. If revalidation fails because the asset or portfolio disappeared or moved, or the collision set changed, roll back and return `409`; `404` is reserved for step-1 authorization failures.
5. Perform the reparent or merge using the rules in §5. Deduplicate splits before reassigning transactions, delete the losing asset's split-sync row before the asset, delete the survivor's split-sync row on a merge, and reparent a source survivor only after the destination collision row is removed.
6. Commit once. Any validation error, constraint violation, or database failure rolls back everything.

Register the handler in Rocket and the OpenAPI document. Mount it under `/api/portfolios` with `/<source_portfolio_id>/assets/<asset_id>/move` so the resulting path is exactly the one above. The reparent/merge logic uses the existing asset and transaction keys. This feature still requires the separate provenance migration for the new column, backfill, foreign key, and index.

## 8. Errors and concurrency

| Status | Meaning |
| --- | --- |
| `400` | After authorization, source and destination are the same portfolio. |
| `404` | Source asset, source portfolio, or destination portfolio is missing or inaccessible. |
| `409` | Identity is ambiguous or conflicting, split rows conflict, the collision set changed, or another concurrent change makes the request unsafe. |
| `422` | The JSON body or `collision_survivor` value is invalid. |
| `503` | A lock wait, deadlock, serialization failure, statement timeout (SQLSTATE `40001`, `40P01`, `55P03`, `57014`), or pool connection-acquire timeout (`sqlx::Error::PoolTimedOut`) interrupted the transaction; nothing changed and the response carries `Retry-After: 2`. |
| `500` | Another database failure occurred; the transaction rolled back. |

Every error response produced by the handler leaves the database unchanged and follows §7.1's `ApiError` contract; `503` also includes `Retry-After: 2`. The route requires owner-level access to both portfolios because a merge can remove an asset row.

## 9. User interface

- Add a **Move** action beside **Delete** on each holding row.
- The first dialog lists the user's other portfolios and requires a destination different from the source.
- The dialog includes an **“If a matching asset exists”** choice: **Destination asset** (default) or **Source asset**. The browser does not rely on incomplete collision detection in loaded state.
- **Review move** opens a separate confirmation modal. It states the source and destination portfolios and their `base_currency` values, the selected collision-survivor policy (noting that the source asset survives when no collision exists), that retained BUY/SELL/SPLIT history keeps its provenance except that exact duplicate splits collapse to the surviving asset's split row and provenance, and the applicable cross-currency and merge P&L effects. It must not claim the actual collision, actual surviving asset, or actual duplicate-split row before the server evaluates the move.
- Only **Confirm move** calls the API. Cancel or close either dialog sends no request and changes nothing.
- For a cross-currency move, the confirmation compares the source and destination portfolios' `base_currency` values and warns that reports will be recalculated in the destination base currency; stored transaction values are not rewritten. Portfolio API payloads and frontend types expose `base_currency` so this warning is correct even when a restored portfolio's `currency` and `base_currency` differ.
- For a merge, the confirmation warns that pooling histories can change historical realized P&L, cost basis, lot attribution, and open/unrealized figures for existing sells, even without a currency change (§10).
- On success, refresh both portfolios and their reports, then select the destination so the moved asset is visible.
- On a `409`, show the server's explanation and refresh both portfolios before allowing another attempt. Never show a success message or a partial UI update for a failed move.

## 10. Reporting effects

- The source portfolio's reports exclude the moved asset; the destination portfolio's reports include its complete history.
- A merged asset is replayed as one asset, so its split history applies to the combined holdings according to transaction dates.
- A merge pools both histories into one asset. Even with matching asset currencies and no cross-currency effect, a destination (or surviving) sell can be matched against lots from the other asset, so historical realized P&L, cost basis, lot attribution, and open/unrealized figures may change. This is expected and the confirmation modal warns about it.
- After a cross-currency move, destination tax, statement, performance, and sell-P&L reports use the destination base currency and existing dated-FX logic. Realized and unrealized figures may change; this is expected and is warned about in the UI.
- Adding or displaying provenance changes attribution only; it does not itself change quantities, cost basis, FX conversion, or tax calculations. The merge's combined-history replay and the cross-currency effects above are separate. The metrics engine's existing placeholder volatility, Sharpe ratio, beta, and correlation outputs are unchanged.

## 11. Portfolio deletion

`DELETE /api/portfolios/{id}` must check both asset ownership/content and transaction provenance references. If both apply, return the provenance-specific response first; otherwise return the asset-content conflict. Change the route's error responder so both conflict causes use the JSON `ApiError` shape rather than a bare `Status::Conflict`.

If any transaction anywhere references the portfolio as its provenance, return `409` with a stable error code and a message naming the portfolio and the number of referencing transactions, for example:

```json
{
  "error": "portfolio_provenance_references",
  "detail": "Cannot delete portfolio “Retirement”: 4 transactions still list it as their provenance portfolio.",
  "transactions": 4
}
```

If the portfolio has no provenance references but still contains assets, return `409` with the stable code `portfolio_has_assets` and a message naming the portfolio, for example:

```json
{
  "error": "portfolio_has_assets",
  "detail": "Cannot delete portfolio “Retirement”: it still contains assets."
}
```

The foreign key and index back the rule against races; the route precheck provides the clear client-facing error. Map the provenance foreign key's own violation (by constraint name) to the same `409` rather than a raw `500`; do not misreport unrelated foreign-key failures, such as an `assets.portfolio_id` race, as provenance references. Moving an asset out does not remove the block while its transactions retain that provenance. Deleting the referencing transactions can make deletion possible again, provided the portfolio has no assets.

The frontend portfolio-delete handler must read the `409` body: for `portfolio_provenance_references`, show `detail` and the `transactions` count; for `portfolio_has_assets`, keep the existing assets-only message; if a legacy bare `409` arrives without a body, retain that assets-only fallback. Both named cases need frontend coverage (§14). Document both conflict causes (and the route's `404` and `500` responses) in the route's OpenAPI responses.

## 12. Backup v3

### 12.1 Format

Backup v3 adds a required `provenance_portfolio_ref` to each bundle transaction. The value must exactly match a `BundlePortfolio.bundle_ref` in the same bundle, never a raw database portfolio ID; empty or unknown refs are validation errors.

The writer emits v3 and the accepted set remains backward-compatible: v1, v2, and v3 are accepted. Generate `docs/backup-schema/v3.json` with `cargo run --bin backend_rust -- --print-backup-schema > ../docs/backup-schema/v3.json` from `backend_rust/`, and update `docs/backup-schema/README.md`. When v3 becomes current, v2 becomes a released artifact: stop generating it, add a SHA-256 pin for `v2.json` in `backend_rust/src/backup/schema.rs` alongside the existing v1 pin, repoint the in-tree current-schema drift guard in that module and the `Backup schema is up to date` CI diff in `.github/workflows/ci.yml` from `v2.json` to `v3.json`; update backup test version expectations (accepted `[1, 2, 3]`, export emits `3`), the version constants in `backend_rust/src/backup/mod.rs`, and every rejected "newer version" probe (`3` → `4`) in `backend_rust/src/backup/mod.rs` and `backend_rust/tests/backup_test.rs`; and update source/OpenAPI descriptions that name `v2.json`. Released v1/v2 artifacts are not rewritten.

For v1/v2 input, the upgrader assigns each transaction the `bundle_ref` of its containing portfolio. This is the only origin available in those older files.

### 12.2 Export

Compute the transitive closure of provenance references and validate it inside the same `REPEATABLE READ` read snapshot that builds the bundle, under the caller's user id — not as a separate route-level precheck. Use caller-owned portfolio data for validation; do not add portfolios automatically or emit transactions from an unselected portfolio. Every referenced portfolio must belong to the caller and already be present in `portfolio_ids`; the builder must never emit a `provenance_portfolio_ref` absent from `bundle.portfolios`.

If a referenced portfolio is missing or not owned by the caller, return the existing not-found response rather than revealing another user's portfolio details. If a referenced portfolio is caller-owned but absent from the selection, return `422` with a clear list of all missing IDs, including references discovered through another referenced portfolio. Do not substitute the containing portfolio and do not emit provenance-only portfolio entries. The selection must include the full referenced portfolios so their bundle refs can be restored.

### 12.3 Restore

Validate that every `provenance_portfolio_ref` names a portfolio in the bundle. Insert all bundle portfolios first and build a bundle-ref-to-new-database-ID map. Insert assets and then transactions only after that map exists.

Each restored transaction receives the newly allocated portfolio ID mapped from its provenance ref. This preserves cross-portfolio provenance even though restore allocates new portfolio IDs.

Replace mode deletes every portfolio owned by the caller. Before deleting any of those portfolios, delete all transactions in all of them, so the new provenance foreign key does not turn a valid replace into a raw `500`. Copy mode uses the same ref mapping without deleting existing data.

## 13. Non-goals

- Cross-user transfers.
- Partial-asset or individual-transaction transfers.
- Merging different instruments or different known venues.
- Editing provenance after transaction creation.
- Rewriting transaction values to preserve the source portfolio's currency figures.
- Move-specific MCP or CSV-import operations; ordinary import and transaction writes still derive provenance as described in §6.1.
- Provider calls during a move or merge.
- Provenance-only entries in backup exports.

## 14. Acceptance tests

The implementation must cover, at minimum:

1. A no-collision reparent preserves the asset ID, every transaction ID/value/date/provenance, and related asset state.
2. Destination-survivor and source-survivor merges combine histories correctly, remove the losing asset row, remove only the explicitly deduplicated split rows, and pool both histories so a destination sell can be rematched to a losing-asset lot; assert the resulting historical realized P&L/cost basis change is intentional.
3. Identical splits (same UTC timestamp, ratio, and fee) are deduplicated under the surviving row with its provenance; different ratios, fees, or timestamps on the same day refuse the whole request.
4. Ambiguous identities, multiple matches, different instruments, different asset currencies or provider symbols on a merge, and multiple destination collisions refuse without changes.
5. A no-collision cross-currency reparent and a currency-compatible merge use destination-base-currency reports without rewriting transactions.
6. Provenance backfill; automatic creation via HTTP transaction creation, staged import, and split synchronization; immutability of retained transactions during moves/merges; and display in transaction, tax-lot, lot-match, and single-sell P&L payloads, the transaction ledger and tax-report views, and report CSV.
7. Portfolio deletion returns the specific provenance `409` (`portfolio_provenance_references`) with portfolio name and reference count and the asset-content `409` (`portfolio_has_assets`); the database constraint backs the check; unrelated foreign-key failures are not misreported; and the frontend branches on both codes, showing provenance `detail`/count while retaining the assets-conflict message for the asset-content case.
8. Same-user authorization and `404` behavior for another user's source, destination, or asset; `400` for same portfolio after authorization; `422` for invalid JSON or `collision_survivor`; with the `ApiError` bodies asserted against its OpenAPI responses.
9. Backup v3 round-trip with cross-portfolio provenance, v1/v2 upgrade defaults, ref-to-new-ID mapping on restores including replace mode with cross-portfolio provenance, and `422` export refusal listing unselected provenance portfolios, including a reference exposed by another selected portfolio; export never emits a provenance ref absent from `bundle.portfolios` and runs schema/ownership/closure checks in the same `REPEATABLE READ` snapshot that builds the bundle.
10. UI coverage for both dialogs, no API call before Confirm move, cancel-without-request, corrected confirmation wording (selected survivor policy without pre-claiming collision facts), merge P&L warning, cross-currency base-currency warning, success refresh/selection, and `409` server-explanation handling.
11. A concurrency and rollback test showing that a failed move cannot leave a partial reparent or merge, and that a lock wait, deadlock, serialization failure, statement timeout, or pool connection-acquire timeout maps to retryable `503` with `Retry-After` and changes nothing.
12. A currency- and provider-compatible merge with an older losing-asset history deletes both split-sync rows, and the next sync covers the combined history.

The implementation must also pass the repository's existing backend gates, frontend lint/tests, OpenAPI route/schema checks, and backup schema/version checks. Regenerate `docs/openapi/openapi.json` with `cargo run --bin backend_rust -- --print-openapi > ../docs/openapi/openapi.json` from `backend_rust/`, generate `docs/backup-schema/v3.json` as described in §12.1, run `npm run generate-types` from `frontend/` to update `src/types/api.d.ts`, and update `docs/backup-schema/README.md`; do not edit released v1/v2 artifacts. Regenerate the SQLx offline cache after applying the migration (`cargo sqlx prepare -- --all-targets`), then pass `cargo sqlx prepare --check -- --all-targets`. Update the pinned inventories and expectations in `backend_rust/scripts/check_migrations.sh` (10 tables, 68 columns, plus the provenance column pin), `backend_rust/tests/foreign_keys_test.rs` (9 foreign keys, 2 cascades, 1 RESTRICT), `backend_rust/tests/route_coverage_test.rs` (30 API operations and 19 graded routes), `backend_rust/tests/backup_test.rs` (version expectations such as accepted `[1, 2, 3]`, export `3`, and newer-version probes bumped to `4`), `backend_rust/src/backup/mod.rs` (version constants and unit tests, including a rejected "newer version" probe at `4`), `backend_rust/src/backup/schema.rs` (v2 SHA-256 pin and v3 drift guard), and `.github/workflows/ci.yml` (backup-schema diff against `v3.json`). In the frontend, update the hand-maintained `src/types.ts` and `utils/decimal.ts` normalizers/mocks/tests, not only generated `api.d.ts`, and add `base_currency` to `PortfolioOut` API payloads/constructors and the hand-maintained frontend `Portfolio` type (the generated `api.d.ts` will follow OpenAPI once regenerated) so the cross-currency warning uses actual base currencies.
