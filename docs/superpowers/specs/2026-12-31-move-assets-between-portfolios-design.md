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
- `uq_split_asset_date` permits at most one `SPLIT` per asset per UTC calendar day.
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

Normalize symbols with the existing uppercase rule, ISINs with the existing uppercase rule, and venues with the existing MIC normalization.

A destination asset is a collision candidate when it has the same uppercased symbol, or the same normalized ISIN and the venues are not two different known MICs (the venues match or at least one is missing).

If more than one destination asset is a candidate, refuse as ambiguous.

For a single candidate:

- Venues must be identical after normalization, including both being absent. If exactly one venue is present, refuse as ambiguous. Different known venues are not merged; if the symbols also match, the symbol candidate is refused because the venues are incompatible.
- If both ISINs are present, they must match. If only one ISIN is present, refuse as ambiguous. If both ISINs are absent, the uppercased symbol must match.
- If the same symbol has different non-empty ISINs or incompatible venues, refuse rather than combining different instruments.
- For a merge, normalized asset currency codes must match. Different asset currencies refuse as conflicting: the survivor's currency cannot safely reinterpret the losing asset's transaction values without rewriting them.
- For a merge, the effective split-sync provider symbol must be identical for both assets (the resolved `provider_symbol`, otherwise the asset label fallback). Different provider symbols refuse as ambiguous, because the surviving identity is retained and a later sync cannot be guaranteed to cover both histories. This check uses stored identity state and makes no provider call.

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
- A non-duplicate SPLIT from the losing asset is reassigned in the same way.
- Two split rows are duplicates only when they have the same UTC timestamp, equal numeric quantity and price values (the two split-ratio components), and equal numeric fees. Compare numbers, not their text spellings. This deliberately requires the same timestamp: choosing one of two different same-day timestamps can change same-day lot ordering. Provenance does not make two identical split events distinct.
- For a duplicate pair, keep the surviving asset's split row and its original provenance. Remove the losing duplicate row and its provenance. This is the explicit exception to retaining every transaction row.
- If only one asset has a split on a day, that row moves with its original provenance.
- If same-day split rows are not exact duplicates under the rule above, including when their timestamps differ, refuse the merge rather than guessing which event or ordering to use.

## 6. Provenance

### 6.1 Storage and write rules

Add `transactions.provenance_portfolio_id` as a `BIGINT` column. The migration adds it nullable, backfills it, then sets it `NOT NULL` and adds an index and an `ON DELETE RESTRICT` foreign key to `portfolios(id)`.

The migration backfills each existing transaction from its asset's current `portfolio_id`. The backfill does not rewrite the asset, transaction values, or provenance of any other row.

For non-restore writes, including HTTP transaction creation, staged import, and split synchronization, derive provenance from the asset's current portfolio inside the write path. The provenance portfolio must belong to the same user as the asset; enforce this in every write path and in backup validation. Clients do not supply or edit provenance. Provenance is immutable after creation.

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

### 7.2 Transaction flow

1. Use `AuthedUser`, `require_asset_in` for the source asset/path, and `require` for the destination, all at `Access::Owner`. Missing or inaccessible resources return `404`.
2. Begin one Postgres transaction.
3. Lock the source and destination portfolio rows in ascending portfolio-ID order, then lock every asset row in those two portfolios in ascending asset-ID order. Use the same order for every move so opposite-direction requests cannot deadlock.
4. Re-read the assets after locking. Revalidate ownership, the source asset's portfolio, and the collision set.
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
| `500` | A database failure occurred; the transaction rolled back. |

Every error response leaves the database unchanged. The route requires owner-level access to both portfolios because a merge can remove an asset row.

## 9. User interface

- Add a **Move** action beside **Delete** on each holding row.
- The first dialog lists the user's other portfolios and requires a destination different from the source.
- The dialog includes an **“If a matching asset exists”** choice: **Destination asset** (default) or **Source asset**. The browser does not rely on incomplete collision detection in loaded state.
- **Review move** opens a separate confirmation modal. It summarizes the source and destination, the surviving asset, retention of BUY/SELL history, the one-row duplicate-split rule (including which timestamp and provenance are retained), and any cross-currency effect.
- Only **Confirm move** calls the API. Cancel or close either dialog sends no request and changes nothing.
- For a cross-currency move, the confirmation warns that reports will be recalculated in the destination portfolio's base currency; stored transaction values are not rewritten.
- On success, refresh both portfolios and their reports, then select the destination so the moved asset is visible.
- On a `409`, show the server's explanation and refresh both portfolios before allowing another attempt. Never show a success message or a partial UI update for a failed move.

## 10. Reporting effects

- The source portfolio's reports exclude the moved asset; the destination portfolio's reports include its complete history.
- A merged asset is replayed as one asset, so its split history applies to the combined holdings according to transaction dates.
- After a cross-currency move, destination tax, statement, performance, and sell-P&L reports use the destination base currency and existing dated-FX logic. Realized and unrealized figures may change; this is expected and is warned about in the UI.
- Adding or displaying provenance changes attribution only; it does not itself change quantities, cost basis, FX conversion, or tax calculations. The merge's combined-history replay and the cross-currency effects above are separate. The metrics engine's existing placeholder volatility, Sharpe ratio, beta, and correlation outputs are unchanged.

## 11. Portfolio deletion

`DELETE /api/portfolios/{id}` must check both asset ownership/content and transaction provenance references. If both apply, return the provenance-specific response first; otherwise retain the existing asset-content conflict behavior. Change the route's error responder so the provenance conflict is the JSON body below rather than a bare `Status::Conflict`.

If any transaction anywhere references the portfolio as its provenance, return `409` with a stable error code and a message naming the portfolio and the number of referencing transactions, for example:

```json
{
  "error": "portfolio_provenance_references",
  "detail": "Cannot delete portfolio “Retirement”: 4 transactions still list it as their provenance portfolio.",
  "transactions": 4
}
```

The foreign key and index enforce the rule against races; the route precheck provides the clear client-facing error, and a foreign-key violation during the delete maps to the same `409` rather than a raw `500`. Moving an asset out does not remove the block while its transactions retain that provenance. Deleting the referencing transactions can make deletion possible again, provided the portfolio has no assets.

## 12. Backup v3

### 12.1 Format

Backup v3 adds a required `provenance_portfolio_ref` to each bundle transaction. The value must exactly match a `BundlePortfolio.bundle_ref` in the same bundle, never a raw database portfolio ID; empty or unknown refs are validation errors.

The writer emits v3 and the accepted set remains backward-compatible: v1, v2, and v3 are accepted. Generate `docs/backup-schema/v3.json` with `cargo run --bin backend_rust -- --print-backup-schema > ../docs/backup-schema/v3.json` from `backend_rust/`, and update `docs/backup-schema/README.md`. When v3 becomes current, v2 becomes a released artifact: stop generating it and add a SHA-256 pin for `v2.json` in `backup/schema.rs`, alongside the existing v1 pin. Released v1/v2 artifacts are not rewritten.

For v1/v2 input, the upgrader assigns each transaction the `bundle_ref` of its containing portfolio. This is the only origin available in those older files.

### 12.2 Export

Before writing an export, compute the transitive closure of provenance references using caller-owned portfolio data for validation only. Every referenced portfolio must belong to the caller and already be present in `portfolio_ids`; do not add portfolios automatically or emit transactions from an unselected portfolio.

If any referenced portfolio is absent from the selection, return `422` with a clear list of all missing IDs, including references discovered through another referenced portfolio. A referenced portfolio that is not owned by the caller is invalid; use the existing not-found response rather than revealing another user's portfolio details. Do not substitute the containing portfolio and do not emit provenance-only portfolio entries. The selection must include the full referenced portfolios so their bundle refs can be restored.

### 12.3 Restore

Validate that every `provenance_portfolio_ref` names a portfolio in the bundle. Insert all bundle portfolios first and build a bundle-ref-to-new-database-ID map. Insert assets and then transactions only after that map exists.

Each restored transaction receives the newly allocated ID mapped from its provenance ref. This preserves cross-portfolio provenance even though restore allocates new portfolio IDs.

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
2. Destination-survivor and source-survivor merges combine histories correctly, remove the losing asset row, and remove only the explicitly deduplicated split rows.
3. Identical splits (same UTC timestamp, ratio, and fee) are deduplicated under the surviving row with its provenance; different ratios, fees, or timestamps on the same day refuse the whole request.
4. Ambiguous identities, multiple matches, different instruments, different asset currencies or provider symbols on a merge, and multiple destination collisions refuse without changes.
5. A no-collision cross-currency reparent and a currency-compatible merge use destination-base-currency reports without rewriting transactions.
6. Provenance backfill, automatic creation, immutability of retained transactions during moves/merges, and display in transaction/report payloads and CSV.
7. Portfolio deletion returns the specific provenance `409` with portfolio name and reference count; the database constraint backs the check.
8. Same-user authorization and `404` behavior for another user's source, destination, or asset.
9. Backup v3 round-trip with cross-portfolio provenance, v1/v2 upgrade defaults, ref-to-new-ID mapping on restore, and `422` export refusal listing unselected provenance portfolios, including a reference exposed by another selected portfolio.
10. UI coverage for both dialogs, cancel-without-request, confirmation, success refresh/selection, cross-currency warning, and `409` handling.
11. A concurrency or rollback test showing that a failed move cannot leave a partial reparent or merge.
12. A currency- and provider-compatible merge with an older losing-asset history deletes both split-sync rows, and the next sync covers the combined history.

The implementation must also pass the repository's existing backend gates, frontend lint/tests, OpenAPI route/schema checks, and backup schema/version checks. Regenerate `docs/openapi/openapi.json` with `cargo run --bin backend_rust -- --print-openapi > ../docs/openapi/openapi.json` from `backend_rust/`, generate `docs/backup-schema/v3.json` as described in §12.1, run `npm run generate-types` from `frontend/` to update `src/types/api.d.ts`, and update `docs/backup-schema/README.md`; do not edit released v1/v2 artifacts.
