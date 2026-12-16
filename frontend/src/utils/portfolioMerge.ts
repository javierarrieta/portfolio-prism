import type { Asset, Portfolio } from '../types';

/**
 * Merge a `GET /portfolios/` payload over the portfolios already in state, keeping the
 * transaction rows a detail load had already filled in.
 *
 * Why this exists: the list route answers **every** asset with `transactions: []`
 * (`backend_rust/src/api_routes/portfolios.rs`, `list_portfolios`) and only
 * `GET /portfolios/<id>` fills the rows in. So a list response is not a smaller version of
 * the same truth — for the `assets[].transactions` field it is the absence of one, and
 * storing it wholesale erases rows that were loaded a moment earlier.
 *
 * That erasure used to be invisible, and then #93 made the asset-delete confirm quote
 * `asset.transactions` back to the human as the number about to be destroyed. An asset that
 * reads as empty is an asset the dialog offers to delete as empty. The durable form of that
 * bad state is closed at the source in `App.tsx` (step 4 of `fetchPortfolioData` throws
 * rather than leaving the list payload standing); this closes the racing form, where step 4
 * *succeeded* and a later list response overwrote it. `fetchPortfolios` runs once on mount
 * and explicitly after create, delete and demo load; a superseded mount-time response (or
 * an explicit refetch) can still land after a detail load and has nothing to order itself
 * against.
 *
 * The rule is deliberately narrow, and it is per asset rather than per portfolio: an
 * incoming asset keeps its own rows whenever it has any, and only an asset arriving with
 * none borrows the rows already on hand for that same asset id. Nothing here invents rows,
 * and nothing resurrects a set the detail load reported empty — a portfolio whose
 * transactions were deleted stays deleted, because the detail load that proved it empty
 * went through this same state first.
 */
export function mergeLoadedAssets(previous: Portfolio[], incoming: Portfolio[]): Portfolio[] {
  if (previous.length === 0) return incoming;
  return incoming.map((portfolio) => {
    const seen = previous.find((p) => p.id === portfolio.id);
    if (!seen?.assets?.length || !portfolio.assets?.length) return portfolio;
    const loaded = new Map(seen.assets.map((a) => [a.id, a]));
    const assets: Asset[] = portfolio.assets.map((asset) => {
      if (asset.transactions?.length) return asset;
      const held = loaded.get(asset.id);
      return held?.transactions?.length ? { ...asset, transactions: held.transactions } : asset;
    });
    return { ...portfolio, assets };
  });
}
