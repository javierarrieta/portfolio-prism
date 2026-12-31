import { describe, it, expect } from 'vitest';
import { mergeLoadedAssets } from '../../utils/portfolioMerge';
import type { Asset, Portfolio } from '../../types';

/**
 * The list/detail seam in `App.tsx`'s `fetchPortfolios`.
 *
 * `GET /portfolios/` answers every asset with `transactions: []`; only
 * `GET /portfolios/<id>` fills the rows in. Storing the list payload wholesale therefore
 * erases rows that were already loaded, and the asset-delete confirm quotes those rows back
 * to the human as the number about to be destroyed — an asset that reads as empty is an
 * asset the dialog offers to delete as empty.
 *
 * The racing form of that is what this file pins: step 4 of `fetchPortfolioData` succeeds,
 * and a later list response (for example an explicit post-create/demo refetch, or a late
 * mount-time response) overwrites it. `AppAssetDelete.test.tsx` holds the call site to it;
 * these cases hold the rule to its edges.
 */

const asset = (id: number, transactions: number[]): Asset => ({
  id,
  portfolio_id: 1,
  symbol: id === 1 ? 'AAPL' : 'VTI',
  name: `Asset ${id}`,
  asset_type: 'STOCK',
  currency: 'USD',
  isin: null,
  transactions: transactions.map((txId) => ({
    id: txId,
    asset_id: id,
    type: 'BUY' as const,
    quantity: 10,
    price: 100,
    fee: 0,
    date: '2024-01-15',
    provenance_portfolio_id: 1,
    provenance_portfolio_name: 'Origin',
  })),
});

const portfolio = (id: number, assets: Asset[]): Portfolio => ({
  id,
  name: `Portfolio ${id}`,
  currency: 'USD',
  base_currency: 'USD',
  assets,
});

describe('mergeLoadedAssets', () => {
  it('keeps rows a detail load already fetched when the list carries none', () => {
    const loaded = [portfolio(1, [asset(1, [11, 12, 13])])];
    // Exactly what `GET /portfolios/` answers for the same portfolio: the asset is there,
    // its transactions are not.
    const listed = [portfolio(1, [asset(1, [])])];

    const merged = mergeLoadedAssets(loaded, listed);

    expect(merged[0].assets[0].transactions.map((t) => t.id)).toEqual([11, 12, 13]);
  });

  it('takes the incoming rows when the payload carries rows of its own', () => {
    // The merge is a defence against one route's known blind spot, not a veto on list
    // responses. If the list ever does send rows, they win — they are the fresher read.
    const loaded = [portfolio(1, [asset(1, [11, 12, 13])])];
    const listed = [portfolio(1, [asset(1, [21])])];

    const merged = mergeLoadedAssets(loaded, listed);

    expect(merged[0].assets[0].transactions.map((t) => t.id)).toEqual([21]);
  });

  it('merges per asset, not per portfolio', () => {
    // The blind spot is a field on an asset, not the asset array being empty, so the rule
    // has to be per asset: one asset arriving with rows must not drag a second asset's
    // erased ones along with it, and one arriving empty must not borrow a neighbour's.
    const loaded = [portfolio(1, [asset(1, [11]), asset(2, [])])];
    const listed = [portfolio(1, [asset(1, [21]), asset(2, [])])];

    const merged = mergeLoadedAssets(loaded, listed);

    expect(merged[0].assets[0].transactions.map((t) => t.id)).toEqual([21]);
    expect(merged[0].assets[1].transactions).toEqual([]);
  });

  it('borrows only from the same asset, never from a neighbour in the same portfolio', () => {
    const loaded = [portfolio(1, [asset(1, [11]), asset(2, [22])])];
    // Asset 2 arrives empty from the list route while asset 1 arrives with rows of its own.
    const listed = [portfolio(1, [asset(1, [21]), asset(2, [])])];

    const merged = mergeLoadedAssets(loaded, listed);

    expect(merged[0].assets[1].transactions.map((t) => t.id)).toEqual([22]);
  });

  it('leaves an asset the detail load proved empty empty', () => {
    // Otherwise a deleted asset's rows would be resurrected from the previous state, and
    // the delete confirm would quote a set the server no longer has forever, not once.
    const loaded = [portfolio(1, [asset(1, [])])];
    const listed = [portfolio(1, [asset(1, [])])];

    const merged = mergeLoadedAssets(loaded, listed);

    expect(merged[0].assets[0].transactions).toEqual([]);
  });

  it('carries every other field from the list payload, not from the stale copy', () => {
    // Only `assets` is preserved. A renamed portfolio, a new currency, a changed symbol —
    // all of those have to come from the response that knows about them.
    const loaded: Portfolio[] = [{ ...portfolio(1, [asset(1, [11])]), name: 'Old name', currency: 'EUR' }];
    const listed: Portfolio[] = [{ ...portfolio(1, [asset(1, [])]), name: 'New name', currency: 'USD' }];

    const merged = mergeLoadedAssets(loaded, listed);

    expect(merged[0].name).toBe('New name');
    expect(merged[0].currency).toBe('USD');
    expect(merged[0].assets[0].transactions).toHaveLength(1);
  });

  it('follows the payload for portfolios that are new and drops ones that are gone', () => {
    // The merge is over the incoming list, not a union: a portfolio deleted in another tab
    // must not survive because it was here when this tab loaded.
    const loaded = [portfolio(1, [asset(1, [11])]), portfolio(2, [asset(1, [12])])];
    const listed = [portfolio(1, [asset(1, [])]), portfolio(3, [])];

    const merged = mergeLoadedAssets(loaded, listed);

    expect(merged.map((p) => p.id)).toEqual([1, 3]);
    expect(merged[1].assets).toEqual([]);
  });

  it('is a no-op on the first load, when there is nothing to preserve', () => {
    const listed = [portfolio(1, [asset(1, [])])];

    expect(mergeLoadedAssets([], listed)).toBe(listed);
  });
});
