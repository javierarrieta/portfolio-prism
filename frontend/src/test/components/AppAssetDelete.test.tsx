import { describe, it, expect, vi, afterEach } from 'vitest';
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import App from '../../App';
import { server } from '../mocks/server';
import { http, HttpResponse } from 'msw';

/**
 * The asset-delete confirm as the rendered app actually asks it.
 *
 * `utils/AssetDelete.test.ts` owns the flow; this owns the *data the flow is fed*, which no
 * unit test can see because `deleteAsset` is handed an array by a caller. The case pinned
 * here is the one that makes the confirm's number load-bearing: `GET /portfolios/` answers
 * every asset with `transactions: []`, `fetchPortfolios` re-runs on every portfolio switch,
 * and a list response that lands after the detail load used to erase the rows the detail
 * load had just filled in. The dialog then offers to delete a 3-row asset as an empty one.
 *
 * `mergeLoadedAssets` is what stops that; `utils/PortfolioMerge.test.ts` covers the merge's
 * edges, and this covers the call site — which is the half that can be unwired by accident.
 */

const HOLDINGS_TAB = 'Holdings & Tax lots';

const assetWith = (transactionIds: number[]) => ({
  id: 1,
  portfolio_id: 1,
  symbol: 'AAPL',
  name: 'Apple Inc.',
  asset_type: 'STOCK',
  sector: 'Technology',
  currency: 'USD',
  isin: null,
  transactions: transactionIds.map((id) => ({
    id,
    asset_id: 1,
    type: 'BUY',
    quantity: 10,
    price: 100,
    fee: 0,
    date: '2024-01-15T00:00:00Z',
  })),
});

const portfolioWith = (transactionIds: number[]) => ({
  id: 1,
  name: 'Test Portfolio',
  currency: 'USD',
  assets: [assetWith(transactionIds)],
});

const TAX_SUMMARY = {
  currency: 'USD',
  total_portfolio_value: 3300,
  total_realized_pnl: 0,
  total_unrealized_pnl: 300,
  assets: [
    {
      symbol: 'AAPL',
      asset_type: 'STOCK',
      current_shares: 30,
      average_cost: 100,
      current_price: 110,
      total_cost: 3000,
      market_value: 3300,
      unrealized_pnl: 300,
      unrealized_roi: 0.1,
      realized_pnl: 0,
      tax_lots: [],
    },
  ],
};

describe('asset delete on the holdings table', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('confirms the rows it has, even when the portfolio list lands afterwards', async () => {
    // The premise, and the reason this is a race rather than a hypothetical: the app fetches
    // the portfolio list twice on a switch — once on mount, once because `fetchPortfolios`
    // is rebuilt whenever `selectedId` changes. The second one is what can arrive late. If
    // that redundant refetch is ever removed, this waits forever below and the clobber is
    // gone with it; retire the case then rather than weakening it.
    let listCalls = 0;
    let listDone = 0;
    let release!: () => void;
    const held = new Promise<void>((resolve) => {
      release = resolve;
    });

    const asked: string[] = [];
    const deleted: string[] = [];
    vi.stubGlobal('alert', vi.fn());
    vi.stubGlobal(
      'confirm',
      vi.fn((message: string) => {
        asked.push(message);
        return true;
      }),
    );

    server.use(
      http.get('/api/portfolios', async () => {
        listCalls += 1;
        const late = listCalls > 1;
        if (late) await held;
        // The list route's blind spot, reproduced exactly: the asset is there, its rows are
        // not, no matter how many the server holds.
        listDone += 1;
        return HttpResponse.json([portfolioWith([])]);
      }),
      http.get('/api/portfolios/:id', () => HttpResponse.json(portfolioWith([11, 12, 13]))),
      http.get('/api/portfolios/:id/tax-summary', () => HttpResponse.json(TAX_SUMMARY)),
      http.delete('/api/assets/:id', async ({ request }) => {
        deleted.push(await request.text());
        return new HttpResponse(null, { status: 204 });
      }),
    );

    const user = userEvent.setup();
    render(<App />);
    await user.click(await screen.findByRole('button', { name: HOLDINGS_TAB }));

    // The detail load has filled the rows in: the dialog quotes three.
    const trash = await screen.findByTitle('Delete Asset');
    await waitFor(() => expect(listCalls).toBeGreaterThanOrEqual(2));
    release();
    await waitFor(() => expect(listDone).toBeGreaterThanOrEqual(2));
    // The response has returned; let its state update flush before the click.
    await new Promise((resolve) => setTimeout(resolve, 50));

    await user.click(trash);

    expect(asked).toHaveLength(1);
    expect(asked[0]).toContain('shows 3 transactions for AAPL.');
    expect(asked[0]).not.toContain('no transactions');
    // The damage, asserted rather than inferred from the wording: erased rows are not just
    // a wrong sentence, they are an empty id list sent against an asset holding three.
    expect(deleted).toHaveLength(1);
    expect(JSON.parse(deleted[0])).toEqual({ transaction_ids: [11, 12, 13] });
  });

  it('refreshes before it claims to have refreshed', async () => {
    // The `changed` alert says "the list has been refreshed", so the refresh has to be
    // behind it, not in front of it. Asserted as an order because that is the whole claim:
    // an alert raised first tells the human to delete again over a screen still showing the
    // stale rows, and the retry then names the same stale ids and fails the same way.
    const order: string[] = [];
    vi.stubGlobal('alert', vi.fn(() => order.push('alert')));
    vi.stubGlobal('confirm', vi.fn(() => true));

    server.use(
      http.get('/api/portfolios/:id', () => {
        order.push('detail');
        return HttpResponse.json(portfolioWith([11, 12, 13]));
      }),
      http.get('/api/portfolios/:id/tax-summary', () => HttpResponse.json(TAX_SUMMARY)),
      http.delete('/api/assets/:id', () => {
        order.push('delete');
        return HttpResponse.json(
          { error: 'asset_changed', detail: 'the asset now has 4 transaction(s)', transactions: 4 },
          { status: 409 },
        );
      }),
    );

    const user = userEvent.setup();
    render(<App />);
    await user.click(await screen.findByRole('button', { name: HOLDINGS_TAB }));
    await user.click(await screen.findByTitle('Delete Asset'));

    await waitFor(() => expect(order).toContain('alert'));
    const since = order.slice(order.indexOf('delete'));
    expect(since).toEqual(['delete', 'detail', 'alert']);
  });
});
