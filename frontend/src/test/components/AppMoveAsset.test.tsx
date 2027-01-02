import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { cleanup, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { http, HttpResponse } from 'msw'
import App from '../../App'
import type { Portfolio, TaxSummary } from '../../types'
import { server } from '../mocks/server'

const asset = {
  id: 11,
  portfolio_id: 1,
  symbol: 'AAPL',
  name: 'Apple Inc.',
  asset_type: 'STOCK' as const,
  currency: 'USD',
  isin: null,
  transactions: [],
}

const portfolios: Portfolio[] = [
  {
    id: 1,
    name: 'Source Portfolio',
    currency: 'USD',
    base_currency: 'USD',
    assets: [asset],
  },
  {
    id: 2,
    name: 'Destination Portfolio',
    currency: 'USD',
    base_currency: 'EUR',
    assets: [],
  },
]

const taxSummary: TaxSummary = {
  currency: 'USD',
  total_portfolio_value: 12,
  total_realized_pnl: 0,
  total_unrealized_pnl: 2,
  assets: [{
    symbol: 'AAPL',
    asset_type: 'STOCK',
    current_shares: 1,
    average_cost: 10,
    current_price: 12,
    total_cost: 10,
    market_value: 12,
    unrealized_pnl: 2,
    unrealized_roi: 0.2,
    realized_pnl: 0,
    tax_lots: [],
  }],
}

describe('App move asset flow', () => {
  beforeEach(() => {
    window.localStorage.clear()
    window.history.replaceState({}, '', '/')
  })

  afterEach(() => {
    cleanup()
    vi.restoreAllMocks()
    vi.unstubAllGlobals()
  })

  it('refreshes list and detail data and selects the destination after confirm', async () => {
    let listCalls = 0
    let sourceDetailCalls = 0
    let destinationDetailCalls = 0
    let moveCalls = 0
    let moved = false
    server.use(
      http.get('/api/portfolios', () => {
        listCalls += 1
        return HttpResponse.json(portfolios)
      }),
      http.get('/api/portfolios/1', () => {
        sourceDetailCalls += 1
        return HttpResponse.json(moved ? { ...portfolios[0], assets: [] } : portfolios[0])
      }),
      http.get('/api/portfolios/2', () => {
        destinationDetailCalls += 1
        return HttpResponse.json(moved ? { ...portfolios[1], assets: [asset] } : portfolios[1])
      }),
      http.get('/api/portfolios/:id/tax-summary', () => HttpResponse.json(taxSummary)),
      http.post('/api/portfolios/1/assets/11/move', () => {
        moveCalls += 1
        moved = true
        return HttpResponse.json({ surviving_asset_id: 11, merged: false })
      }),
    )
    const user = userEvent.setup()
    render(<App />)
    await waitFor(() => expect(
      within(screen.getByRole('complementary')).getByRole('combobox'),
    ).toHaveValue('1'))
    await user.click(screen.getByRole('link', { name: 'Holdings & Tax lots' }))
    await user.click(await screen.findByRole('button', { name: 'Move AAPL to another portfolio' }))
    await user.click(screen.getByRole('radio', { name: 'Destination Portfolio' }))
    await user.click(screen.getByRole('button', { name: 'Review move' }))
    await user.click(screen.getByRole('button', { name: 'Confirm move' }))

    await waitFor(() => expect(moveCalls).toBe(1))
    await waitFor(() => expect(
      within(screen.getByRole('complementary')).getByRole('combobox'),
    ).toHaveValue('2'))
    expect(listCalls).toBeGreaterThanOrEqual(2)
    expect(sourceDetailCalls).toBeGreaterThanOrEqual(2)
    // Exactly one destination fetch: the selectedId effect's, not a second direct one.
    expect(destinationDetailCalls).toBe(1)
    // The moved asset is actually shown under the destination, not just selected.
    await screen.findByText('AAPL')
    expect(screen.queryByRole('button', { name: 'Confirm move' })).not.toBeInTheDocument()
  })
})
