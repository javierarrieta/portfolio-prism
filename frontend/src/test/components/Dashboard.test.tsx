import { describe, it, expect, beforeAll, afterAll } from 'vitest'
import { render, screen, waitFor } from '@testing-library/react'
import Dashboard from '../../components/Dashboard'
import type { PortfolioPerformance, TaxSummary } from '../../types'

/**
 * A performance payload.
 *
 * `values` is a series rather than one number because the value axis needs a span to label:
 * given a single point, recharts has one value to work with and the tick set is whatever it
 * decides to invent. Dates are `YYYY-MM-DD` because that is the shape the server actually
 * sends — `stats_engine.rs` builds them with `NaiveDate::to_string()` — and the XAxis has no
 * `tickFormatter`, so it prints them verbatim.
 */
const makePerformance = (
  portfolioValue: number,
  unrealizedPnl: number,
  realizedPnl: number = 0,
  values: number[] = [portfolioValue],
): PortfolioPerformance => ({
  history: values.map((value, i) => ({
    date: new Date(Date.UTC(2024, i, 1)).toISOString().slice(0, 10),
    value,
    daily_return: 0,
    twr: 0,
    cash_flow: 0,
  })),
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

  /**
   * The labels the value axis actually drew.
   *
   * The axis had a hardcoded dollar while every card around it used the portfolio's currency
   * (#91). The performance series is computed in `portfolio.base_currency` (analytics.rs,
   * get_portfolio_performance → StatsEngine) and `taxSummary.currency` is that same
   * base_currency, so the right value was already in scope and the axis had no business
   * picking one.
   *
   * Selected by which axis recharts put them in, not by the shape of the text. The first
   * version was "every `<text>` in the component with a digit that is not a date", which was
   * wrong twice over: it swept in every SVG in the component — the allocation pie included,
   * the moment anyone gives it a label — and it recognised a date by its shape, which only
   * holds while the server sends `2024-01-01` and not the `2024-01-01T00:00:00Z` a `DATE`
   * column serialises to elsewhere in this API. The pie has no cartesian axis, so it cannot
   * reach this selector.
   *
   * `.recharts-yAxis-tick-labels`, not `.recharts-yAxis`: recharts 3 draws tick labels in a
   * `recharts-zIndex-layer_*` sibling of the axis group rather than inside it, so the obvious
   * selector matches nothing — and the `waitFor` in each case below is what turns that into a
   * loud failure instead of a vacuous pass.
   *
   * Deliberately not filtered to "ends in K/M/B" either: that would tie the currency
   * assertion to the compact notation, so a change of abbreviation style would fail these
   * with a confusing message instead of the true one. Whether a tick is compact is
   * `Formatters.test.ts`'s business.
   */
  const moneyAxis = (container: HTMLElement): string[] =>
    [...container.querySelectorAll('.recharts-yAxis-tick-labels .recharts-cartesian-axis-tick-value')]
      .map((node) => node.textContent ?? '')

  it('draws the value axis in the portfolio currency', async () => {
    const { container } = render(
      <Dashboard
        performance={makePerformance(1234567, 234567, 0, [1000000, 1234567])}
        taxSummary={makeTaxSummary(1234567, 'EUR')}
      />,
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
      <Dashboard
        performance={makePerformance(1234567, 234567, 0, [1000000, 1234567])}
        taxSummary={makeTaxSummary(1234567, 'USD')}
      />,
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
