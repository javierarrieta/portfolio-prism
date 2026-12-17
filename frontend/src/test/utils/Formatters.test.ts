import { describe, it, expect } from 'vitest'
import {
  formatAmount, formatCurrency, formatCurrencyCompact, formatPercent, formatQuantity,
  columnScale, fractionDigits, moneyDigits,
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

  it('keeps an unregistered four-letter code on the safe two-decimal fallback', () => {
    expect(formatCurrency(0.0012, 'FOOB')).toBe('FOOB 0.00')
    expect(formatCurrency(1234.5, 'EURO')).toBe('EURO 1,234.50')
  })

  it('keeps crypto precision up to the satoshi without padding a whole number out', () => {
    // Up to 8, no fixed minimum. A fixed 8 was tried and rejected: eight is BTC's unit and
    // nobody else's (ETH is 18, SOL 9), and it printed a plain `1234.5` as `1,234.50000000`.
    // What the column needs is a scale chosen from its own rows, not one baked in here.
    expect(formatCurrency(0.0012, 'BTC')).toBe('₿ 0.0012')
    expect(formatCurrency(1234.5, 'ETH')).toBe('Ξ 1,234.50')
  })

  it('does not expose binary float noise in a numeric ETH figure', () => {
    // A number may be a computed sum (`0.1 + 0.2` is `0.30000000000000004`); the numeric
    // path is capped at the API's 12-place contract instead of ETH's 18 decimals.
    expect(formatCurrency(0.1 + 0.2, 'ETH')).toBe('Ξ 0.30')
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

  it('does not expose binary float noise in a numeric ETH figure', () => {
    expect(formatAmount(0.1 + 0.2, 'ETH')).toBe('0.30')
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

  it('holds a whole column to one scale when given one', () => {
    // Without a scale these are `100` and `100.5` -- a ragged column. With one they line up,
    // and a column of whole numbers stays whole instead of gaining six zeros.
    expect(formatQuantity(100, 1)).toBe('100.0')
    expect(formatQuantity(100.5, 1)).toBe('100.5')
    expect(formatQuantity(100, 0)).toBe('100')
  })

  it('keeps exact string quantities when a column scale is supplied', () => {
    expect(formatQuantity('0.000000001', 9)).toBe('0.000000001')
    expect(formatQuantity('1234567890123456.123456789012', 12))
      .toBe('1,234,567,890,123,456.123456789012')
  })

  it('does not expose binary representation artifacts in quantity columns', () => {
    expect(formatQuantity(97408.265472, columnScale([97408.265472])))
      .toBe('97,408.265472')
    expect(formatQuantity(12345.678901, columnScale([12345.678901])))
      .toBe('12,345.678901')
  })
})

/**
 * How a column decides its own scale.
 *
 * A fixed scale is wrong for somebody whoever picks it: eight decimals is the satoshi and
 * noise on a whole number, two decimals renders a 0.0012 SOL balance as zero. So the column
 * says what it needs, and these tests are where "what it needs" is pinned -- including the
 * float-noise guard, which is the difference between a column that lines up and one that
 * prints seventeen digits nobody chose.
 */
describe('fractionDigits', () => {
  it('counts what a decimal string carries, as written', () => {
    expect(fractionDigits('80.0')).toBe(1)
    expect(fractionDigits('0.00120000')).toBe(8)
    expect(fractionDigits('91')).toBe(0)
    expect(fractionDigits('-2.5')).toBe(1)
  })

  it('counts what a number carries, without believing float noise', () => {
    expect(fractionDigits(1234.5)).toBe(1)
    expect(fractionDigits(0.0012)).toBe(4)
    expect(fractionDigits(100)).toBe(0)
    // The frontend does arithmetic on parsed JSON -- `TransactionLedger` computes
    // quantity * price -- and an f64 does not hold a decimal exactly: 0.1 + 0.2 is
    // 0.30000000000000004. Counting those seventeen digits would push every column that
    // touches a computed figure out to its maximum scale, which is the noise this exists to
    // avoid. Rounding to 16 significant digits suppresses that noise without throwing away
    // the 9-18 decimal places SOL/ETH and the 12-place API contract can carry.
    expect(fractionDigits(0.1 + 0.2)).toBe(1)
    expect(fractionDigits(10400.000000000002)).toBe(0)
  })

  it('keeps real precision past eight decimals for SOL and ETH', () => {
    expect(fractionDigits(0.000000001)).toBe(9)
    expect(fractionDigits(0.0000000001)).toBe(10)
    expect(fractionDigits(0.000000000001)).toBe(12)
    expect(fractionDigits(1e-9, 18)).toBe(9)
    expect(fractionDigits(1e-10, 18)).toBe(10)
  })

  it('does not expose binary representation artifacts at the decimal scale', () => {
    expect(fractionDigits(97408.265472)).toBe(6)
    expect(fractionDigits(12345.678901)).toBe(6)
    expect(fractionDigits(123.456 * 789.012)).toBe(6)
    expect(fractionDigits(7.000000000000001, 18)).toBe(0)
  })

  it('counts a missing or unparseable value as no digits', () => {
    expect(fractionDigits(null)).toBe(0)
    expect(fractionDigits(undefined)).toBe(0)
    expect(fractionDigits('')).toBe(0)
    expect(fractionDigits('n/a')).toBe(0)
  })
})

describe('columnScale', () => {
  it('takes the widest value in the column', () => {
    expect(columnScale(['100.0', '80.000'])).toBe(3)
    expect(columnScale([100, 80])).toBe(0)
  })

  it('clamps to the range the caller declares', () => {
    // Money never prints below its minor units, and nothing prints past a unit's own
    // precision however silly the stored data is.
    expect(columnScale([100, 80], { min: 2 })).toBe(2)
    expect(columnScale(['0.0000000000001'], { min: 2, max: 8 })).toBe(8)
  })

  it("lets a quantity column use the API's full 12-place scale by default", () => {
    expect(columnScale([0.000000001])).toBe(9)
    expect(columnScale([0.000000000001])).toBe(12)
    expect(columnScale(['0.000000000001'])).toBe(12)
  })

  it('answers the minimum for an empty column, not zero', () => {
    // An empty table still has a header, and a header whose column would print 2 dp must not
    // decide the format is 0 and then change when the first row arrives.
    expect(columnScale([], { min: 2 })).toBe(2)
  })
})

describe('moneyDigits', () => {
  it('leaves an ISO currency to its minor units', () => {
    // Widening a USD column to four decimals would contradict ISO 4217 and the screen/CSV
    // contract `types.ts` states: the screen quantises, the file carries the exact figure.
    // ISO money is never ragged, so there is nothing here for it to fix.
    expect(moneyDigits('USD', ['1.2345', '2'])).toBeUndefined()
    expect(moneyDigits('JPY', [1])).toBeUndefined()
    expect(moneyDigits(null, [1])).toBeUndefined()
  })

  it('gives a crypto column the scale its own rows need', () => {
    expect(moneyDigits('BTC', ['1.2345', '2'])).toBe(4)
    expect(moneyDigits('BTC', [100, 2])).toBe(2)
    expect(moneyDigits('BTC', ['0.0000000001'])).toBe(8)
  })

  it('knows a crypto code by its unit, not by whether Intl has heard of it', () => {
    // The defect this exists for: Intl answers 2 dp for any three-letter code and throws on
    // a four-letter one, so before there was a unit registry a small balance printed as
    // `SOL 0.00` and `DOGE 0.00` -- a holding shown as no holding.
    expect(moneyDigits('SOL', ['0.0012'])).toBe(4)
    expect(moneyDigits('DOGE', ['0.0012'])).toBe(4)
  })

  it('takes the scale past the old 8-digit cap and still clamps to the unit', () => {
    expect(moneyDigits('SOL', [0.000000001])).toBe(9)
    expect(moneyDigits('ETH', [0.0000000001])).toBe(10)
    expect(moneyDigits('SOL', ['0.000000000001'])).toBe(9)
    expect(moneyDigits('ETH', [97408.265472])).toBe(6)
  })
})

describe('a column scale handed to the money formatters', () => {
  it('fixes a crypto column to one scale', () => {
    expect(formatCurrency(1234.5, 'BTC', 4)).toBe('₿ 1,234.5000')
    expect(formatCurrency(0.0012, 'BTC', 4)).toBe('₿ 0.0012')
    expect(formatAmount(1234.5, 'BTC', 4)).toBe('1,234.5000')
  })

  it('never prints past the unit, whatever the caller asks for', () => {
    expect(formatCurrency(1, 'BTC', 12)).toBe('₿ 1.00000000')
  })

  it('caps numeric crypto precision at the API scale without throwing on a wider column', () => {
    // ETH's unit precision is 18, but a number is capped at 12 places. The minimum must be
    // capped with it: `Intl` throws `RangeError` when minimum exceeds maximum.
    expect(formatCurrency(1, 'ETH', 18)).toBe('Ξ 1.000000000000')
    expect(formatAmount(1, 'ETH', 18)).toBe('1.000000000000')
  })

  it('leaves an ISO currency alone, because its minor units are a fact', () => {
    expect(formatCurrency(1234.5, 'USD', 4)).toBe('$1,234.50')
    expect(formatAmount(1234.565, 'JPY', 4)).toBe('1,235')
  })

  it('prints a small balance for a code Intl has never heard of', () => {
    expect(formatCurrency(0.0012, 'SOL')).toBe('SOL 0.0012')
    expect(formatCurrency(0.0012, 'DOGE')).toBe('DOGE 0.0012')
  })

  it('does not render a sub-1e-8 SOL/ETH balance as zero', () => {
    expect(formatCurrency(0.000000001, 'SOL', moneyDigits('SOL', [0.000000001])))
      .toBe('SOL 0.000000001')
    expect(formatCurrency(0.0000000001, 'ETH', moneyDigits('ETH', [0.0000000001])))
      .toBe('Ξ 0.0000000001')
  })

  it('does not expose binary artifacts in ETH money columns', () => {
    expect(formatCurrency(97408.265472, 'ETH', moneyDigits('ETH', [97408.265472])))
      .toBe('Ξ 97,408.265472')
  })

  it('keeps exact crypto money strings when a column scale is supplied', () => {
    const value = '123456.123456789012'
    expect(formatCurrency(value, 'ETH', moneyDigits('ETH', [value])))
      .toBe('Ξ 123,456.123456789012')
    expect(formatAmount(value, 'ETH', moneyDigits('ETH', [value])))
      .toBe('123,456.123456789012')
  })

  it('keeps exact crypto strings past twelve digits while numeric input stays capped', () => {
    const value = '1.000000000000000001'
    expect(formatCurrency(value, 'ETH')).toBe('Ξ 1.000000000000000001')
    expect(formatCurrency(value, 'ETH', moneyDigits('ETH', [value])))
      .toBe('Ξ 1.000000000000000001')
    expect(formatAmount(value, 'ETH')).toBe('1.000000000000000001')
    expect(formatCurrency(1, 'ETH', 18)).toBe('Ξ 1.000000000000')
  })
})
