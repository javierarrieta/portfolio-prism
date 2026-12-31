import { http, HttpResponse } from 'msw'
import type { Portfolio, Asset } from '../../types'
import type { AssetType } from '../../types'
import { REPORT_FIXTURE, REPORT_WITH_OPEN_LOTS_FIXTURE } from './reportFixture'

export const handlers = [
  http.get('/api/portfolios', () => {
    const mockPortfolios: Portfolio[] = [
      {
        id: 1,
        name: 'Test Portfolio',
        description: 'A test portfolio',
        currency: 'USD',
        base_currency: 'USD',
        assets: [
          {
            id: 1,
            portfolio_id: 1,
            symbol: 'AAPL',
            name: 'Apple Inc.',
            asset_type: 'STOCK',
            sector: 'Technology',
            currency: 'USD',
            isin: null,
            transactions: []
          }
        ]
      },
      {
        id: 2,
        name: 'Retirement Fund',
        description: 'Retirement savings',
        currency: 'USD',
        base_currency: 'USD',
        assets: []
      }
    ]
    return HttpResponse.json(mockPortfolios)
  }),
  http.get('/api/portfolios/:id', ({ params }) => {
    const id = Number(params.id)
    const mockPortfolio: Portfolio = {
      id,
      name: `Portfolio ${id}`,
      description: `Description for portfolio ${id}`,
      currency: 'USD',
      base_currency: 'USD',
      assets: [
        {
          id: 1,
          portfolio_id: id,
          symbol: 'AAPL',
          name: 'Apple Inc.',
          asset_type: 'STOCK',
          sector: 'Technology',
          currency: 'USD',
          isin: null,
          transactions: []
        }
      ]
    }
    return HttpResponse.json(mockPortfolio)
  }),
  http.post('/api/portfolios', async ({ request }) => {
    const body = (await request.json()) as Partial<Portfolio>
    const newPortfolio: Portfolio = {
      id: 3,
      name: body.name || 'New Portfolio',
      description: body.description,
      currency: body.currency || 'USD',
      base_currency: body.currency || 'USD',
      assets: []
    }
    return HttpResponse.json(newPortfolio, { status: 201 })
  }),
  http.get('/api/assets/:id', ({ params }) => {
    const id = Number(params.id)
    const mockAsset: Asset = {
      id,
      portfolio_id: 1,
      symbol: 'AAPL',
      name: 'Apple Inc.',
      asset_type: 'STOCK',
      sector: 'Technology',
      currency: 'USD',
      isin: null,
      transactions: []
    }
    return HttpResponse.json(mockAsset)
  }),
  http.post('/api/portfolios/:portfolioId/assets', async ({ params, request }) => {
    const { portfolioId } = params
    const body = (await request.json()) as { symbol: string; name: string; asset_type: string; currency: string }
    const newAsset: Asset = {
      id: 999,
      portfolio_id: Number(portfolioId),
      symbol: body.symbol.toUpperCase(),
      name: body.name,
      asset_type: body.asset_type.toUpperCase() as AssetType,
      sector: undefined,
      currency: body.currency || 'USD',
      isin: null,
      transactions: []
    }
    return HttpResponse.json(newAsset, { status: 201 })
  }),
  http.post('/api/portfolios/:portfolioId/assets/:assetId/transactions', async ({ params, request }) => {
    const { assetId } = params
    const raw = (await request.json()) as Record<string, unknown>
    // Mirrors the rule the real server enforces: money travels as an exact decimal
    // string. Answering 400 here — rather than papering over it with String() — is
    // what makes a regression to JSON numbers fail a test loudly instead of passing
    // quietly while the production server rejects the same payload.
    const numericFields = ['quantity', 'price', 'fee'].filter((f) => typeof raw[f] === 'number')
    if (numericFields.length > 0) {
      return HttpResponse.json(
        { message: `${numericFields.join(', ')} must be sent as a decimal string, not a JSON number` },
        { status: 400 }
      )
    }
    const body = raw as unknown as { type: string; quantity: string; price: string; fee: string; date: string }
    return HttpResponse.json({
      id: 1000,
      asset_id: Number(assetId),
      type: body.type.toUpperCase(),
      quantity: body.quantity,
      price: body.price,
      fee: body.fee,
      date: body.date
    }, { status: 201 })
  }),
   http.delete('/api/portfolios/:id', () => {
     return HttpResponse.json(null, { status: 204 })
   }),
   http.get('/api/portfolios/:id/performance', () => {
     return HttpResponse.json({ metrics: { portfolio_value: 5000 } })
   }),
   http.get('/api/portfolios/:id/tax-summary', ({ request }) => {
     const url = new URL(request.url)
     // The dated report and the legacy summary are the same route, so this is a branch rather
     // than a second handler (MSW matches by path and takes the first). Without it the report
     // tab would receive the summary body and its renderer would show nothing, which is the
     // failure the dated tests exist to catch.
     if (url.searchParams.has('from') || url.searchParams.has('to')) {
       return HttpResponse.json(
         url.searchParams.get('kinds')?.includes('OPEN_LOT')
           ? REPORT_WITH_OPEN_LOTS_FIXTURE
           : REPORT_FIXTURE,
       )
     }
     return HttpResponse.json({ currency: 'USD', total_portfolio_value: 5000, total_realized_pnl: 0, total_unrealized_pnl: 0, assets: [] })
   }),
   http.get('/api/portfolios/:id/transactions', () => {
     return HttpResponse.json([
       { id: 1, asset_id: 1, type: 'BUY', quantity: 100, price: 50, fee: 0, date: '2024-01-15T00:00:00Z', provenance_portfolio_id: 1, provenance_portfolio_name: 'Origin' },
       { id: 2, asset_id: 1, type: 'SPLIT', quantity: 2, price: 1, fee: 0, date: '2024-06-01T00:00:00Z', provenance_portfolio_id: 1, provenance_portfolio_name: 'Origin' },
     ])
   }),
   // Registered before the :id route on purpose: MSW takes the first match, so a
   // wildcard below would make any specific route above it unreachable.
   http.get('/api/transactions/999/pnl', () => new HttpResponse(null, { status: 404 })),
   http.get('/api/transactions/:id/pnl', ({ params }) => {
     const id = Number(params.id)
     return HttpResponse.json({
       transaction_id: id, asset_id: 1, symbol: 'AAPL', asset_type: 'STOCK',
       strategy: 'FIFO', threshold_days: 30,
       currency: 'USD', asset_currency: 'USD', fx_applied: false, split_applied: false,
       sell_date: '2024-12-01T00:00:00Z',
       sell_provenance_portfolio_id: 1, sell_provenance_portfolio_name: 'Origin',
       sold_qty: '80.0', price: '130.0', fee: '0.0',
       proceeds: '10400.0', cost_basis: '8400.0', realized_pnl: '2000.0', roi: '0.238',
       matched_qty: '80.0', unmatched_qty: '0.0',
       matches: [
         { buy_transaction_id: 1, buy_date: '2024-01-01T00:00:00Z', buy_provenance_portfolio_id: 1, buy_provenance_portfolio_name: 'Origin', buy_price: '100.0',
           unit_cost: '100.0', matched_qty: '60.0', lot_qty_before_match: '60.0',
           cost_basis: '6000.0', proceeds: '7800.0', pnl: '1800.0', holding_days: 335, term: null },
         { buy_transaction_id: 2, buy_date: '2024-06-01T00:00:00Z', buy_provenance_portfolio_id: 1, buy_provenance_portfolio_name: 'Origin', buy_price: '120.0',
           unit_cost: '120.0', matched_qty: '20.0', lot_qty_before_match: '40.0',
           cost_basis: '2400.0', proceeds: '2600.0', pnl: '200.0', holding_days: 183, term: null },
       ],
     })
   }),
   http.all('*', () => {
     return HttpResponse.json({ error: 'not implemented' }, { status: 501 })
   })
 ]

/**
 * Opt-in `401` for every `/api` route.
 *
 * Not in `handlers`: the existing suites assume an authenticated backend, so a
 * global `401` would fail all of them. Tests that want the unauthenticated
 * behaviour install this with `server.use(...)`, which is also how it stays honest
 * about matching what the backend actually sends.
 */
export const unauthorizedAll = http.all('/api/*', () =>
  HttpResponse.json({ error: 'unauthenticated' }, { status: 401 }),
)
