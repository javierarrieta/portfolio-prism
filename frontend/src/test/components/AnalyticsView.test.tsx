import { describe, it, expect } from 'vitest'
import { render, screen } from '@testing-library/react'
import AnalyticsView from '../../components/AnalyticsView'
import type { PortfolioPerformance } from '../../types'

const performanceWithExposure = (exposure: number): PortfolioPerformance => ({
  history: [{
    date: '2024-01-01',
    value: exposure,
    daily_return: 0,
    twr: 0,
    cash_flow: 0,
  }],
  correlation_matrix: {},
  metrics: {
    volatility: 0,
    sharpe_ratio: 0,
    beta: 1,
    portfolio_value: exposure,
    beta_adjusted_exposure: exposure,
    unrealized_pnl: 0,
    realized_pnl: 0,
  },
})

describe('AnalyticsView', () => {
  it('formats a small SOL exposure with its unit precision instead of zero', () => {
    render(<AnalyticsView performance={performanceWithExposure(0.0012)} currency="SOL" />)
    expect(screen.getByText('SOL 0.0012')).toBeInTheDocument()
  })

  it('renders a DOGE exposure without throwing', () => {
    render(<AnalyticsView performance={performanceWithExposure(0.0012)} currency="DOGE" />)
    expect(screen.getByText('DOGE 0.0012')).toBeInTheDocument()
  })
})
