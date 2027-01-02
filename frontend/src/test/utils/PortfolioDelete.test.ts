import { describe, expect, it } from 'vitest'
import { deletePortfolioMessage } from '../../utils/portfolioDelete'

const assetsMessage = 'Cannot delete portfolio: it still contains assets. Remove all assets first.'

describe('deletePortfolioMessage', () => {
  it('uses the server provenance detail and keeps the count contract', () => {
    expect(deletePortfolioMessage(409, {
      error: 'portfolio_provenance_references',
      detail: 'Cannot delete Origin: 4 transaction(s) still list it as their provenance portfolio.',
      transactions: 4,
    })).toBe('Cannot delete Origin: 4 transaction(s) still list it as their provenance portfolio. (4 transactions)')
  })

  it('uses the assets sentence for asset conflicts and legacy bare 409s', () => {
    expect(deletePortfolioMessage(409, { error: 'portfolio_has_assets' })).toBe(assetsMessage)
    expect(deletePortfolioMessage(409, null)).toBe(assetsMessage)
    expect(deletePortfolioMessage(409, {})).toBe(assetsMessage)
  })

  it('provides a provenance fallback and a generic non-409 message', () => {
    expect(deletePortfolioMessage(409, { error: 'portfolio_provenance_references' }))
      .toBe('This portfolio is still referenced as transaction provenance.')
    expect(deletePortfolioMessage(500, { error: 'internal_error' })).toBe('Failed to delete portfolio')
  })
})
