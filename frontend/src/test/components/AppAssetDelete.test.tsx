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
 * every asset with `transactions: []`, and a list response that lands after the detail load
 * would erase the rows the detail load had just filled in. The dialog then offers to delete
 * a 3-row asset as an empty one.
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

  it('keeps the late list response from erasing transaction rows after create refetch', async () => {
    let releaseList!: () => void;
    const held = new Promise<void>((resolve) => { releaseList = resolve; });
    let listCalls = 0;
    let releaseRefetch = false;
    const asked: string[] = [];
    const deleted: string[] = [];
    vi.stubGlobal('alert', vi.fn());
    vi.stubGlobal('confirm', vi.fn((message: string) => { asked.push(message); return true; }));
    server.use(
      http.post('/api/portfolios', () => HttpResponse.json({ id: 3, name: 'Created', description: '', currency: 'USD', assets: [] }, { status: 201 })),
      http.get('/api/portfolios', async () => {
        listCalls += 1;
        if (listCalls > 1) {
          await held;
          releaseRefetch = true;
          return HttpResponse.json([{ ...portfolioWith([]), id: 3 }]);
        }
        return HttpResponse.json([portfolioWith([])]);
      }),
      http.get('/api/portfolios/:id', ({ params }) => HttpResponse.json(
        Number(params.id) === 3 ? { ...portfolioWith([11, 12, 13]), id: 3 } : portfolioWith([11, 12, 13]),
      )),
      http.get('/api/portfolios/:id/tax-summary', () => HttpResponse.json(TAX_SUMMARY)),
      http.delete('/api/assets/:id', async ({ request }) => {
        deleted.push(await request.text());
        return new HttpResponse(null, { status: 204 });
      }),
    );
    const user = userEvent.setup();
    render(<App />);
    await user.click(await screen.findByRole('button', { name: 'New Portfolio' }));
    await user.type(screen.getByPlaceholderText(/Long-term Growth/), 'Created');
    await user.click(screen.getByRole('button', { name: 'Create Portfolio' }));
    await waitFor(() => expect(listCalls).toBeGreaterThanOrEqual(2));
    await user.click(await screen.findByRole('link', { name: HOLDINGS_TAB }));
    const trash = await screen.findByTitle('Delete Asset');
    releaseList();
    await waitFor(() => expect(releaseRefetch).toBe(true));
    await new Promise((resolve) => setTimeout(resolve, 50));
    await user.click(trash);
    expect(asked[0]).toContain('shows 3 transactions for AAPL.');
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
    await user.click(await screen.findByRole('link', { name: HOLDINGS_TAB }));
    await user.click(await screen.findByTitle('Delete Asset'));

    await waitFor(() => expect(order).toContain('alert'));
    const since = order.slice(order.indexOf('delete'));
    expect(since).toEqual(['delete', 'detail', 'alert']);
  });
});
