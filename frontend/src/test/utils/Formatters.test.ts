import { describe, it, expect } from 'vitest'
import { formatCurrency, formatCurrencyCompact, formatPercent } from '../../utils/formatters'

/**
 * Money as the app prints it.
 *
 * `formatCurrency` prints a figure a human reads exactly; `formatCurrencyCompact` prints a
 * ruler marking for a chart axis. They disagree on purpose — see the doc comment on the
 * compact one — and the disagreement is only safe while both survive a junk currency code,
 * because `portfolios.base_currency` is `TEXT NOT NULL DEFAULT 'USD'` with no CHECK
 * (`backend_rust/migrations/0001_init.sql:45`).
 */

describe('formatCurrencyCompact', () => {
  it('puts the portfolio currency on the tick', () => {
    expect(formatCurrencyCompact(1234567, 'EUR')).toBe('€1.2M')
    expect(formatCurrencyCompact(1234567, 'USD')).toBe('$1.2M')
    expect(formatCurrencyCompact(1234567, 'GBP')).toBe('£1.2M')
  })

  it('is not the full figure — an axis has six of these and 60px of column', () => {
    expect(formatCurrencyCompact(123456.78, 'USD')).not.toBe(formatCurrency(123456.78, 'USD'))
    expect(formatCurrencyCompact(123456.78, 'USD')).toBe('$123.5K')
  })

  it('keeps the symbol on a zero and on a loss', () => {
    // A tick that drops the symbol is a tick that silently means dollars again.
    expect(formatCurrencyCompact(0, 'EUR')).toBe('€0')
    expect(formatCurrencyCompact(-4200, 'EUR')).toBe('-€4.2K')
  })

  it('leaves a small value unabbreviated', () => {
    expect(formatCurrencyCompact(250, 'EUR')).toBe('€250')
  })

  it('survives a currency code Intl refuses instead of taking the dashboard down', () => {
    // Measured, not assumed: Intl throws RangeError for '', 'us', 'EURO' and '123', and
    // nothing above the column constrains base_currency. An uncaught throw inside a tick
    // formatter blanks the whole dashboard, not the axis.
    for (const junk of ['', 'us', 'EURO', '123']) {
      expect(() => formatCurrencyCompact(1234567, junk)).not.toThrow()
      expect(formatCurrencyCompact(1234567, junk)).toContain('1.2M')
    }
  })

  it('uses the crypto symbol for a base currency that is not ISO 4217', () => {
    // Intl accepts 'BTC' and would print `BTC 1.2M`; the map is a display decision the
    // compact form inherits rather than contradicts.
    expect(formatCurrencyCompact(1234567, 'BTC')).toBe('₿ 1.2M')
    expect(formatCurrencyCompact(1234567, 'ETH')).toBe('Ξ 1.2M')
  })

  it('treats a missing value as zero rather than NaN', () => {
    expect(formatCurrencyCompact(null, 'EUR')).toBe('€0')
    expect(formatCurrencyCompact(undefined, 'EUR')).toBe('€0')
  })
})

describe('formatCurrency', () => {
  it('still prints the exact figure the axis form refuses to', () => {
    expect(formatCurrency(123456.78, 'EUR')).toBe('€123,456.78')
  })

  it('survives the same junk code', () => {
    expect(formatCurrency(1234.5, 'EURO')).toBe('EURO 1,234.50')
  })
})

describe('formatPercent', () => {
  it('signs a gain and leaves a loss alone', () => {
    expect(formatPercent(0.1234)).toBe('+12.34%')
    expect(formatPercent(-0.1234)).toBe('-12.34%')
  })
})
