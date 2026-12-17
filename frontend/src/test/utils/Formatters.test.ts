import { describe, it, expect } from 'vitest'
import {
  formatAmount, formatCurrency, formatCurrencyCompact, formatPercent, formatQuantity,
} from '../../utils/formatters'

/**
 * Money as the app prints it.
 *
 * `formatCurrency` prints a figure a human reads exactly; `formatCurrencyCompact` prints a
 * ruler marking for a chart axis. They disagree on purpose — see the doc comment on the
 * compact one — and the disagreement is only safe while both survive a junk currency code,
 * because `portfolios.base_currency` is `TEXT NOT NULL DEFAULT 'USD'` with no CHECK
 * (`backend_rust/migrations/0001_init.sql:45`).
 *
 * The compact assertions match a symbol and a magnitude, never a whole string, and that is
 * not laziness. How many decimals a runtime prints under `maximumFractionDigits: 1` is the
 * engine's business: Node 20's V8 printed `€0.0` and `€250.0` where Node 24 prints `€0` and
 * `€250` (nodejs/node#57137), and WebKit has ignored `maximumFractionDigits` under compact
 * notation altogether (WebKit#246646). CI's Node is not the runtime either — a browser is —
 * so a test that pins the digits is testing ICU and fails on whichever engine is not this
 * one. `DateFormat.test.ts` makes the same argument about locale-formatted dates: "a test
 * that only passes on one runtime is its own bug". What this file owns is WHICH symbol and
 * WHICH magnitude.
 */
describe('formatCurrencyCompact', () => {
  it('puts the portfolio currency on the tick', () => {
    expect(formatCurrencyCompact(1234567, 'EUR')).toMatch(/^€1(\.\d+)?M$/)
    expect(formatCurrencyCompact(1234567, 'USD')).toMatch(/^\$1(\.\d+)?M$/)
    expect(formatCurrencyCompact(1234567, 'GBP')).toMatch(/^£1(\.\d+)?M$/)
  })

  it('is not the full figure — an axis has six of these and 60px of column', () => {
    const tick = formatCurrencyCompact(123456.78, 'USD')
    expect(tick).not.toBe(formatCurrency(123456.78, 'USD'))
    expect(tick).toMatch(/^\$123(\.\d+)?K$/)
    // The difference that matters, stated directly: compact never groups thousands, the full
    // figure always does. Holds however many decimals the runtime decides to print.
    expect(tick).not.toContain(',')
  })

  it('keeps the symbol on a zero and on a loss', () => {
    // A tick that drops the symbol is a tick that silently means dollars again.
    expect(formatCurrencyCompact(0, 'EUR')).toMatch(/^-?€0(\.0+)?$/)
    expect(formatCurrencyCompact(-4200, 'EUR')).toMatch(/^-€4(\.\d+)?K$/)
  })

  it('leaves a small value unabbreviated', () => {
    expect(formatCurrencyCompact(250, 'EUR')).toMatch(/^€250(\.0+)?$/)
  })

  it('survives a currency code Intl refuses instead of taking the dashboard down', () => {
    // Measured, not assumed: Intl throws RangeError for 'us', 'EURO' and '123', and nothing
    // above the column constrains base_currency. An uncaught throw inside a tick formatter
    // blanks the whole dashboard, not the axis. The fallback echoes the code back, so the
    // tick still says what it is when the runtime has never heard of it.
    for (const junk of ['us', 'EURO', '123']) {
      expect(() => formatCurrencyCompact(1234567, junk)).not.toThrow()
      // None of these contains a regex metacharacter; this is a fixture, not user input.
      expect(formatCurrencyCompact(1234567, junk)).toMatch(new RegExp(`^${junk} 1(\\.\\d+)?M$`))
    }
  })

  it('falls back to dollars on a blank code rather than printing a bare number', () => {
    // The one case the zero/loss test above exists to forbid. `Dashboard` guards this with
    // `taxSummary.currency || 'USD'`, but the formatter's own contract takes any string and
    // `base_currency` has no CHECK, so it guards itself.
    for (const blank of ['', '   ']) {
      expect(formatCurrencyCompact(1234567, blank)).toMatch(/^\$1(\.\d+)?M$/)
    }
  })

  it('uses the crypto symbol for a base currency that is not ISO 4217', () => {
    // Intl accepts 'BTC' and would print `BTC 1.2M`; the map is a display decision the
    // compact form inherits rather than contradicts.
    expect(formatCurrencyCompact(1234567, 'BTC')).toMatch(/^₿ 1(\.\d+)?M$/)
    expect(formatCurrencyCompact(1234567, 'ETH')).toMatch(/^Ξ 1(\.\d+)?M$/)
  })

  it('treats a missing value as zero rather than NaN', () => {
    expect(formatCurrencyCompact(null, 'EUR')).toMatch(/^-?€0(\.0+)?$/)
    expect(formatCurrencyCompact(undefined, 'EUR')).toMatch(/^-?€0(\.0+)?$/)
  })
})

describe('formatCurrency', () => {
  it('still prints the exact figure the axis form refuses to', () => {
    expect(formatCurrency(123456.78, 'EUR')).toBe('€123,456.78')
  })

  it('survives the same junk code', () => {
    expect(formatCurrency(1234.5, 'EURO')).toBe('EURO 1,234.50')
  })

  it('falls back to dollars on a blank code, same as the compact form', () => {
    expect(formatCurrency(1234.5, '')).toBe('$1,234.50')
  })

  it('keeps crypto precision up to the satoshi without padding a whole number out', () => {
    // Up to 8, no fixed minimum. A fixed 8 was tried and rejected: eight is BTC's unit and
    // nobody else's (ETH is 18, SOL 9), and it printed a plain `1234.5` as `1,234.50000000`.
    // What the column needs is a scale chosen from its own rows, not one baked in here.
    expect(formatCurrency(0.0012, 'BTC')).toBe('₿ 0.0012')
    expect(formatCurrency(1234.5, 'ETH')).toBe('Ξ 1,234.50')
  })
})

describe('formatAmount', () => {
  it('prints the figure without a currency symbol, because the statement states it once', () => {
    expect(formatAmount(1234.5, 'EUR')).toBe('1,234.50')
    expect(formatAmount(-800, 'USD')).toBe('-800.00')
  })

  it('uses the currency minor units Intl decides, including zero-decimal currencies', () => {
    expect(formatAmount(1234.565, 'JPY')).toBe('1,235')
    expect(formatAmount(1234.565, 'EUR')).toBe('1,234.57')
  })

  it('keeps the crypto precision and drops the crypto symbol', () => {
    expect(formatAmount(1.23456789, 'BTC')).toBe('1.23456789')
    expect(formatAmount(1234.5, 'ETH')).toBe('1,234.50')
  })

  it('does not leave a separator gap after the minus sign on space-separated currencies', () => {
    expect(formatAmount(1234.5, 'CHF')).toBe('1,234.50')
    expect(formatAmount(-1234.5, 'CHF')).toBe('-1,234.50')
  })

  it('survives a junk code and falls back to dollars for a blank one', () => {
    expect(formatAmount(1234.5, 'EURO')).toBe('1,234.50')
    expect(formatAmount(1234.5, '')).toBe('1,234.50')
  })

  it('treats a missing value as zero rather than NaN', () => {
    expect(formatAmount(null, 'EUR')).toBe('0.00')
    expect(formatAmount(undefined, 'USD')).toBe('0.00')
  })
})

describe('formatPercent', () => {
  it('signs a gain and leaves a loss alone', () => {
    expect(formatPercent(0.1234)).toBe('+12.34%')
    expect(formatPercent(-0.1234)).toBe('-12.34%')
  })
})

/**
 * Quantities are pinned as whole strings, unlike the compact money formatter above.
 *
 * The difference is the locale argument: `formatQuantity` names `en-US` and takes no compact
 * notation, so the grouping and the digits are the runtime's only if ICU's `en-US` data
 * changes — which `formatCurrency` already assumes it will not. What is being pinned is the
 * absence of the browser's locale: `1000` must print `1,000`, never `1.000`, whichever zone or
 * locale the machine running the suite happens to have.
 */
describe('formatQuantity', () => {
  it('groups thousands the same way regardless of the runtime locale', () => {
    expect(formatQuantity(1000)).toBe('1,000')
    expect(formatQuantity(1234567)).toBe('1,234,567')
  })

  it('prints a whole holding with no decimals and a fractional one with up to six', () => {
    expect(formatQuantity(10)).toBe('10')
    expect(formatQuantity(1234.5)).toBe('1,234.5')
    expect(formatQuantity(0.1234567)).toBe('0.123457')
  })

  it('takes a string, because the payload carries decimals as strings', () => {
    expect(formatQuantity('2500')).toBe('2,500')
  })

  it('prints zero rather than blanking a missing value', () => {
    expect(formatQuantity(null)).toBe('0')
  })
})
