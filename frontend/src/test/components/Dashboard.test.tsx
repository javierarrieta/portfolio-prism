import { describe, it, expect, beforeAll, afterAll } from 'vitest'
import { render, screen, waitFor } from '@testing-library/react'
import Dashboard from '../../components/Dashboard'
import type { PortfolioPerformance, TaxSummary } from '../../types'

const makePerformance = (portfolioValue: number, unrealizedPnl: number, realizedPnl: number = 0): PortfolioPerformance => ({
  history: [
    { date: '2024-01-01', value: portfolioValue, daily_return: 0, twr: 0, cash_flow: 0 },
  ],
  correlation_matrix: {},
  metrics: {
    volatility: 0,
    sharpe_ratio: 0,
    beta: 1,
    portfolio_value: portfolioValue,
    beta_adjusted_exposure: portfolioValue,
    unrealized_pnl: unrealizedPnl,
    realized_pnl: realizedPnl,
  },
})

const makeTaxSummary = (marketValue: number, currency: string = 'USD'): TaxSummary => ({
  assets: [
    {
      symbol: 'AAPL',
      asset_type: 'STOCK',
      current_shares: 10,
      average_cost: 150,
      current_price: 175,
      total_cost: 1500,
      market_value: marketValue,
      unrealized_pnl: marketValue - 1500,
      unrealized_roi: 0.1667,
      realized_pnl: 0,
      tax_lots: [],
    },
  ],
  currency,
  total_portfolio_value: marketValue,
  total_realized_pnl: 0,
  total_unrealized_pnl: marketValue - 1500,
})

const REAL_GBCR = HTMLElement.prototype.getBoundingClientRect
const REAL_RESIZE_OBSERVER = (globalThis as Record<string, unknown>).ResizeObserver

/**
 * Give the charts a layout to measure.
 *
 * jsdom has no layout engine: `getBoundingClientRect()` returns zeros and there is no
 * `ResizeObserver`, so recharts' `ResponsiveContainer` concludes it has 0x0 of canvas and
 * renders nothing at all — no axis, no ticks, nothing to assert on. Both are stubbed for
 * this file only, and restored after it, because making every component test in the suite
 * render charts is a change nobody asked for.
 *
 * Without this the axis-currency cases below would assert nothing: the tick they check does
 * not exist in a plain jsdom render.
 */
beforeAll(() => {
  HTMLElement.prototype.getBoundingClientRect = () =>
    ({ width: 800, height: 300, top: 0, left: 0, right: 800, bottom: 300, x: 0, y: 0, toJSON() {} }) as DOMRect
  class StubResizeObserver {
    private callback: (entries: unknown[]) => void
    constructor(callback: (entries: unknown[]) => void) { this.callback = callback }
    observe(target: Element) { this.callback([{ target, contentRect: { width: 800, height: 300 } }]) }
    unobserve() {}
    disconnect() {}
  }
  ;(globalThis as Record<string, unknown>).ResizeObserver = StubResizeObserver
})

afterAll(() => {
  HTMLElement.prototype.getBoundingClientRect = REAL_GBCR
  ;(globalThis as Record<string, unknown>).ResizeObserver = REAL_RESIZE_OBSERVER
})

/** Every text node recharts drew, axis labels included. */
const chartText = (container: HTMLElement): string[] =>
  [...container.querySelectorAll('svg text')].map((node) => node.textContent ?? '')

describe('Dashboard', () => {
  it('shows 0% allocation instead of Infinity when totalValue is zero', () => {
    const performance = makePerformance(0, 0)
    const taxSummary = makeTaxSummary(1750)
    taxSummary.total_portfolio_value = 0

    render(<Dashboard performance={performance} taxSummary={taxSummary} />)

    expect(screen.queryByText('Infinity')).not.toBeInTheDocument()
    const legendItems = screen.getAllByText(/%$/)
    expect(legendItems.length).toBeGreaterThan(0)
    expect(legendItems[0].textContent).toBe('0%')
  })

  it('shows correct allocation percentage when totalValue is non-zero', () => {
    const performance = makePerformance(10000, 1000)
    const taxSummary = makeTaxSummary(5000, 'USD')
    taxSummary.total_portfolio_value = 10000

    render(<Dashboard performance={performance} taxSummary={taxSummary} />)

    const legendItems = screen.getAllByText(/%$/)
    expect(legendItems.length).toBeGreaterThan(0)
    expect(legendItems[0].textContent).toBe('50%')
  })

  it('shows zero values for all metrics when portfolio_value is zero', () => {
    const performance = makePerformance(0, 0)
    const taxSummary = makeTaxSummary(0)

    render(<Dashboard performance={performance} taxSummary={taxSummary} />)

    const zeroValues = screen.getAllByText('$0.00')
    expect(zeroValues.length).toBeGreaterThanOrEqual(1)
  })

  // The performance series is computed in `portfolio.base_currency` (analytics.rs, 
  // get_portfolio_performance → StatsEngine), and `taxSummary.currency` is that same
  // base_currency, so the axis has the right currency available and had no business
  // hardcoding one. Issue #91.
  //
  // A money tick is anything the axis labelled that is not a date. Deliberately not
  // "anything ending in K/M/B": that would tie the currency assertion to the compact
  // notation, so a change of abbreviation style would fail these with a confusing message
  // instead of the true one. Whether a tick is compact is `Formatters.test.ts`'s business.
  const moneyAxis = (container: HTMLElement) =>
    chartText(container).filter((t) => /\d/.test(t) && !/^\d{4}-\d{2}-\d{2}$/.test(t))

  const twoPointPerformance = (): PortfolioPerformance => ({
    history: [
      { date: '2024-01-01', value: 1000000, daily_return: 0, twr: 0, cash_flow: 0 },
      { date: '2024-02-01', value: 1234567, daily_return: 0.23, twr: 0.23, cash_flow: 0 },
    ],
    correlation_matrix: {},
    metrics: {
      volatility: 0, sharpe_ratio: 0, beta: 1, portfolio_value: 1234567,
      beta_adjusted_exposure: 1234567, unrealized_pnl: 234567, realized_pnl: 0,
    },
  })

  it('draws the value axis in the portfolio currency', async () => {
    const { container } = render(
      <Dashboard performance={twoPointPerformance()} taxSummary={makeTaxSummary(1234567, 'EUR')} />,
    )
    await waitFor(() => expect(moneyAxis(container).length).toBeGreaterThan(0))

    // Asserted as "every money tick carries the euro, none carries a dollar", not as one
    // exact label: which ticks recharts chooses is its business, and a test that pins
    // '€1.2M' breaks the day it decides to draw four of them instead of two.
    for (const tick of moneyAxis(container)) {
      expect(tick).toContain('€')
      expect(tick).not.toContain('$')
    }
  })

  it('still draws it in dollars when the portfolio is in dollars', async () => {
    // The overcorrection check. A fix that dropped the symbol for a bare number would pass
    // the EUR case and quietly make USD portfolios ambiguous instead.
    const { container } = render(
      <Dashboard performance={twoPointPerformance()} taxSummary={makeTaxSummary(1234567, 'USD')} />,
    )
    await waitFor(() => expect(moneyAxis(container).length).toBeGreaterThan(0))

    for (const tick of moneyAxis(container)) {
      expect(tick).toContain('$')
    }
  })

  it('does not put a dollar glyph on a line that is about freshness, not currency', () => {
    // "Live Market Prices" says the quotes are fresh. A coin glyph next to it reads as the
    // denomination, and on a EUR portfolio it contradicts the card above it.
    const { container } = render(
      <Dashboard performance={makePerformance(1750, 250)} taxSummary={makeTaxSummary(1750, 'EUR')} />,
    )

    expect(screen.getByText('Live Market Prices')).toBeInTheDocument()
    expect(container.querySelector('.lucide-dollar-sign')).toBeNull()
    expect(container.querySelector('.lucide-activity')).not.toBeNull()
  })
})