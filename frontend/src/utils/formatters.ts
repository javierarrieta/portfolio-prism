import { toNumber } from './decimal';
import { MAX_DECIMAL_SCALE } from './csvValidator';

/**
 * The crypto base currencies this app knows, with the precision of each unit.
 *
 * The `decimals` matter more than the `symbol`. `Intl` accepts any three-letter code at 2 dp
 * and throws `RangeError` on a four-letter one, so a crypto code that is not in here prints a
 * small balance as `SOL 0.00` or `DOGE 0.00` -- a holding shown as no holding. The symbols
 * are a display decision; the decimals are a fact about the unit: a satoshi is 1e-8 BTC, a
 * wei 1e-18 ETH, a lamport 1e-9 SOL.
 *
 * It is a list, so it is incomplete by construction, and it fails in the safe direction: a
 * code that is not here behaves exactly as it did before this map existed -- the figure keeps
 * its code in front of it and loses digits, rather than inventing a precision nobody chose.
 *
 * `portfolios.base_currency` is `TEXT NOT NULL DEFAULT 'USD'` with no CHECK
 * (`backend_rust/migrations/0001_init.sql:45`), so anything can arrive here; the crash guard
 * is the `catch` in each formatter, and it is not theoretical -- `Intl` throws `RangeError`
 * for `''`, `'us'`, `'EURO'` and `'123'`.
 */
const CRYPTO_UNITS: Record<string, { symbol: string | null; decimals: number }> = {
  BTC: { symbol: '₿', decimals: 8 },
  ETH: { symbol: 'Ξ', decimals: 18 },
  SOL: { symbol: null, decimals: 9 },
  XRP: { symbol: null, decimals: 6 },
  ADA: { symbol: null, decimals: 6 },
  DOGE: { symbol: null, decimals: 8 },
};

/**
 * A blank code is not a currency.
 *
 * `Intl` throws on `''`, the `catch` in each formatter echoes the code back, and what the
 * user gets is a bare number — which every reader who grew up with dollars reads as dollars.
 * `Dashboard` already guards this with `taxSummary.currency || 'USD'`; both formatters take
 * any string, so they guard it too rather than trusting their one caller.
 */
const orUsd = (currencyCode: string | null | undefined): string =>
  currencyCode && currencyCode.trim() !== '' ? currencyCode : 'USD';

/** Looked up case-insensitively, echoed as it arrived: `btc` is the same unit as `BTC`, but a
 * junk code must still print the letters the user typed, not their uppercase. */
const cryptoUnit = (code: string): { symbol: string | null; decimals: number } | undefined =>
  CRYPTO_UNITS[code.trim().toUpperCase()];

/**
 * Turn `Number.prototype.toPrecision()` output into a plain decimal string. The precision
 * string already carries the rounded significant digits; keeping it as text avoids converting
 * back through a binary float, which would re-introduce representation error at the scale we
 * are trying to measure.
 */
function precisionToPlainDecimal(text: string): string {
  const m = /^(-?)(\d+)(?:\.(\d+))?(?:e([+-]?\d+))?$/i.exec(text);
  if (!m) return text;
  const sign = m[1];
  const int = m[2];
  const frac = m[3] ?? '';
  const exp = m[4] ? Number(m[4]) : 0;
  const digits = int + frac;
  const point = int.length + exp;
  if (point <= 0) return `${sign}0.${'0'.repeat(-point)}${digits}`;
  if (point >= digits.length) return `${sign}${digits}${'0'.repeat(point - digits.length)}`;
  return `${sign}${digits.slice(0, point)}.${digits.slice(point)}`;
}

/**
 * Round `int.frac` to `limit` fractional digits in decimal-string space. Returns the rounded
 * integer and fractional parts; the integer may gain a digit when the fraction carries.
 */
function roundDecimalParts(intPart: string, fracPart: string, limit: number): [string, string] {
  if (fracPart.length <= limit) return [intPart, fracPart];
  const kept = fracPart.slice(0, limit);
  if (fracPart.charCodeAt(limit) - 48 < 5) return [intPart, kept];
  let digits = intPart + kept;
  let i = digits.length - 1;
  while (i >= 0) {
    const d = digits.charCodeAt(i) - 48 + 1;
    if (d < 10) {
      digits = digits.slice(0, i) + String(d) + digits.slice(i + 1);
      break;
    }
    digits = digits.slice(0, i) + '0' + digits.slice(i + 1);
    i -= 1;
  }
  if (i < 0) digits = `1${digits}`;
  return limit === 0 ? [digits, ''] : [digits.slice(0, digits.length - limit), digits.slice(-limit)];
}

/**
 * The fraction digits a value actually carries.
 *
 * Strings are counted as written -- the report payload sends exact decimal strings, and those
 * are the authoritative case. Numbers are first rounded to 16 significant digits, then to the
 * decimal precision the API accepts, because the frontend does arithmetic on parsed JSON
 * (`TransactionLedger` computes `quantity * price`), and `0.1 + 0.2` is `0.30000000000000004`
 * while `10400.000000000002` is a computed cost with float noise in its last digits. Counting
 * those noise digits would force every computed column out to its maximum scale. The decimal
 * arithmetic stays in strings: running the rounded value back through `toFixed()` would expose
 * binary representation error again (for example `97408.265472` becoming
 * `97408.265471999999`). Numeric values are capped at the API's 12-place contract; exact
 * report strings can still carry a crypto unit's full precision.
 */
export function fractionDigits(
  value: string | number | null | undefined,
  maxDecimals: number = MAX_DECIMAL_SCALE,
): number {
  if (value === null || value === undefined || value === '') return 0;
  if (typeof value === 'string') {
    const m = /^-?\d+(?:\.(\d+))?$/.exec(value.trim());
    return m?.[1] ? m[1].length : 0;
  }
  const v = toNumber(value);
  if (!Number.isFinite(v)) return 0;
  const limit = Math.min(Math.max(Math.trunc(maxDecimals), 0), MAX_DECIMAL_SCALE);
  const plain = precisionToPlainDecimal(v.toPrecision(16));
  const m = /^(-?)(\d+)(?:\.(\d+))?$/.exec(plain);
  if (!m) return 0;
  const [, roundedFrac] = roundDecimalParts(m[2], m[3] ?? '', limit);
  return roundedFrac.replace(/0+$/, '').length;
}

/**
 * The scale a column needs: the most fraction digits any of its values carries, clamped.
 *
 * This is what makes a column of figures comparable down its right edge without baking a
 * constant into the formatter. A fixed scale is always wrong for somebody: eight decimals is
 * the satoshi for BTC and noise for a whole number, and two decimals renders a 0.0012 SOL
 * balance as zero. Taking the scale from the rows gives a column that is consistent within
 * itself, never truncates, and pads nothing it did not have to.
 *
 * It does mean a column's formatting depends on the rows in it -- widen a window, gain a row
 * with four decimals, and the whole column moves to four. That is the intended reading: the
 * column is showing what it holds.
 */
export function columnScale(
  values: (string | number | null | undefined)[],
  { min = 0, max = MAX_DECIMAL_SCALE }: { min?: number; max?: number } = {},
): number {
  let scale = min;
  for (const v of values) {
    const d = fractionDigits(v, max);
    if (d > scale) scale = d;
  }
  return Math.min(Math.max(scale, min), max);
}

/**
 * The fixed scale for a money column, or `undefined` to leave the decision to `Intl`.
 *
 * `undefined` for an ISO currency on purpose: its minor units are a fact (USD 2, JPY 0, KWD
 * 3), and widening a USD column to four decimals would contradict both ISO 4217 and the
 * screen-versus-file contract `types.ts:160-170` states -- the screen quantises, the CSV
 * carries the exact figure. ISO money is never ragged, so there is nothing here for it to
 * fix. Crypto is the case with no ISO answer, and that is what this returns a scale for.
 */
export function moneyDigits(
  currencyCode: string | null | undefined,
  values: (string | number | null | undefined)[],
): number | undefined {
  const unit = cryptoUnit(orUsd(currencyCode));
  return unit ? columnScale(values, { min: 2, max: unit.decimals }) : undefined;
}

/**
 * Numeric crypto formatting options for `Intl`: cap the maximum at the API's 12-place
 * contract rather than the unit's full precision (ETH's 18 decimals), because a number may
 * carry float noise -- `0.1 + 0.2` is `0.30000000000000004`. Exact decimal strings still use
 * `formatExactDecimal` up to the unit's own precision. `minimumFractionDigits` follows the
 * same cap because `Intl` throws `RangeError` when it exceeds `maximumFractionDigits`.
 */
function numericCryptoDigits(
  unit: { decimals: number },
  scale: number | undefined,
): { minimumFractionDigits: number; maximumFractionDigits: number } {
  const maximumFractionDigits = Math.min(scale ?? unit.decimals, MAX_DECIMAL_SCALE);
  return {
    minimumFractionDigits: Math.min(scale ?? 2, maximumFractionDigits),
    maximumFractionDigits,
  };
}

export const formatCurrency = (
  value: string | number | null | undefined,
  currencyCode: string = 'USD',
  digits?: number,
): string => {
  const v = toNumber(value);
  const code = orUsd(currencyCode);

  const unit = cryptoUnit(code);
  if (unit) {
    // `digits` is the column's own scale (see `moneyDigits`). Without it: minimum 2 and at
    // most the unit's precision, capped at `MAX_DECIMAL_SCALE` for numeric inputs -- see
    // `numericCryptoDigits`. A fixed minimum was tried and rejected -- it is one asset's unit
    // and nobody else's, and it printed a plain `1,234.5` as `1,234.50000000`.
    //
    // 'en-US' is named rather than inherited, for the reason `formatQuantity` gives: left to
    // the browser, a German reader's grouping separator is a full stop and the figure reads
    // differently in every window. The non-crypto path below already names it.
    const scale = digits === undefined ? undefined : Math.min(Math.max(digits, 0), unit.decimals);
    const prefix = unit.symbol ?? code.trim().toUpperCase();
    const exact = typeof value === 'string'
      ? formatExactDecimal(value, scale ?? 2, scale ?? unit.decimals)
      : null;
    if (exact !== null) return `${prefix} ${exact}`;
    const figure = v.toLocaleString('en-US', numericCryptoDigits(unit, scale));
    return `${prefix} ${figure}`;
  }

  try {
    return new Intl.NumberFormat('en-US', {
      style: 'currency',
      currency: code,
    }).format(v);
  } catch {
    return `${code} ${v.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
  }
};

/**
 * The digits an axis tick is allowed to use.
 *
 * `minimumFractionDigits: 0` is not decoration — it is the difference between output that is
 * the same everywhere and output that is the same *here*. Left implicit, `minimumFractionDigits`
 * resolves from the currency's minor-unit default (2 for EUR) clamped to
 * `maximumFractionDigits`, and how that clamp is applied is engine-dependent: Node 20's V8
 * printed `€0.0` and `€250.0` where Node 24 prints `€0` and `€250` (nodejs/node#57137), and
 * WebKit has ignored `maximumFractionDigits` under compact notation altogether
 * (WebKit#246646). Naming the option takes the decision away from the runtime.
 *
 * It does not take it away completely, which is why `Formatters.test.ts` asserts a symbol and
 * a magnitude rather than a whole string: the runtime that renders this is a browser, not the
 * Node that runs CI.
 */
const COMPACT = {
  notation: 'compact' as const,
  minimumFractionDigits: 0,
  maximumFractionDigits: 1,
};

/**
 * The same money, sized for a chart axis: `€123.5K` where `formatCurrency` gives
 * `€123,456.78`.
 *
 * A separate function rather than an option on `formatCurrency` because the two are used
 * for different things. `formatCurrency` prints a figure a human reads exactly — a card, a
 * tooltip, a statement — and dropping its decimals to fit an axis would round a tax number
 * on a screen that is supposed to be exact. An axis tick is a ruler marking: the magnitude
 * is the information, and `€123,456.78` is both unreadable at six ticks and wider than the
 * axis column.
 *
 * It inherits `CRYPTO_UNITS` and it inherits the fallback, for the reason in that comment:
 * a junk `base_currency` reaching a tick formatter would take the whole dashboard down,
 * not just the axis. A crypto code with no symbol of its own falls through to `Intl`, which
 * prints the code -- `SOL 1.2M` -- and that is the right answer for a tick.
 */
export const formatCurrencyCompact = (value: string | number | null | undefined, currencyCode: string = 'USD'): string => {
  const v = toNumber(value);
  const code = orUsd(currencyCode);

  const unit = cryptoUnit(code);
  if (unit?.symbol) {
    return `${unit.symbol} ${new Intl.NumberFormat('en-US', COMPACT).format(v)}`;
  }

  try {
    return new Intl.NumberFormat('en-US', { style: 'currency', currency: code, ...COMPACT }).format(v);
  } catch {
    return `${code} ${new Intl.NumberFormat('en-US', COMPACT).format(v)}`;
  }
};

/**
 * The same money as `formatCurrency`, without the currency symbol.
 *
 * The printable statement prints the currency once in its run-context line, and repeating the
 * symbol in five columns on every row was width pressure behind the silent-clipping defect on
 * A4. The digits, grouping and minor units stay those of `formatCurrency`: the currency
 * formatter's resolved fraction digits drive an `en-US` decimal format, so JPY still prints
 * 0 dp, EUR 2 dp, and crypto exact strings up to the unit's precision (numeric values are
 * capped at the API's 12 decimal places). Use this only where the currency is stated
 * nearby; a figure on its own screen still needs `formatCurrency`. `digits` behaves as it
 * does there: a column scale for crypto, ignored for an ISO currency whose minor units are
 * a fact.
 */
export const formatAmount = (
  value: string | number | null | undefined,
  currencyCode: string = 'USD',
  digits?: number,
): string => {
  const v = toNumber(value);
  const code = orUsd(currencyCode);

  const unit = cryptoUnit(code);
  if (unit) {
    // Up to the unit's precision (capped at `MAX_DECIMAL_SCALE` for numeric inputs -- see
    // `numericCryptoDigits`), minimum 2 -- see `formatCurrency`. A fixed scale here
    // would pad a whole-number holding out to eight zeros.
    const scale = digits === undefined ? undefined : Math.min(Math.max(digits, 0), unit.decimals);
    const exact = typeof value === 'string'
      ? formatExactDecimal(value, scale ?? 2, scale ?? unit.decimals)
      : null;
    if (exact !== null) return exact;
    return new Intl.NumberFormat('en-US', numericCryptoDigits(unit, scale)).format(v);
  }

  try {
    const { minimumFractionDigits, maximumFractionDigits } = new Intl.NumberFormat('en-US', {
      style: 'currency', currency: code,
    }).resolvedOptions();
    return new Intl.NumberFormat('en-US', {
      minimumFractionDigits,
      maximumFractionDigits,
    }).format(v);
  } catch {
    return new Intl.NumberFormat('en-US', {
      minimumFractionDigits: 2,
      maximumFractionDigits: 2,
    }).format(v);
  }
};

export const formatPercent = (value: string | number | null | undefined): string => {
  const v = toNumber(value);
  return `${v >= 0 ? '+' : ''}${(v * 100).toFixed(2)}%`;
};

/**
 * A canonical decimal string formatted without passing through a binary float. Keeps every
 * digit the payload carried, pads to the requested minimum, and rounds only when the payload
 * has more fraction digits than the scale allows.
 */
function formatExactDecimal(
  value: string,
  minFractionDigits: number,
  maxFractionDigits: number,
): string | null {
  if (!Number.isInteger(minFractionDigits) || !Number.isInteger(maxFractionDigits)) return null;
  if (minFractionDigits < 0 || maxFractionDigits < minFractionDigits) return null;
  const m = /^(-?)(\d+)(?:\.(\d+))?$/.exec(value.trim());
  if (!m) return null;
  let integer = m[2].replace(/^0+(?=\d)/, '');
  let frac = m[3] ?? '';
  [integer, frac] = roundDecimalParts(integer, frac, maxFractionDigits);
  if (frac.length > minFractionDigits) frac = frac.replace(/0+$/, '');
  if (frac.length < minFractionDigits) frac = frac.padEnd(minFractionDigits, '0');
  const grouped = integer.replace(/\B(?=(\d{3})+(?!\d))/g, ',');
  return `${m[1]}${grouped}${frac.length > 0 ? `.${frac}` : ''}`;
}

/**
 * A share count, printed the same way in every browser.
 *
 * `toLocaleString(undefined, …)` takes the *browser's* locale, so `1000` printed `1,000` in
 * en-US and `1.000` in de-DE — on a statement an adviser reconciles against the CSV export,
 * where the same figure is `1000`. That is the argument `dates.ts` makes about
 * `toLocaleDateString()`, and the same fix: name the locale instead of inheriting it. Money
 * already goes through `Intl.NumberFormat('en-US', …)` above, so this is the convention the
 * file had, not a new one.
 *
 * `minimumFractionDigits: 0` is deliberate when no scale is given: a whole holding prints
 * `10`, not `10.000000`. Pass a `scale` -- from `columnScale` over the column's own values --
 * and the column gets one fixed scale instead, so `100` beside `100.5` reads as `100.0` and
 * `100.5` rather than a ragged pair. Same trade as crypto money in `formatCurrency`: the
 * column decides, and it never pads a column of whole numbers out to six zeros.
 */
export const formatQuantity = (
  value: string | number | null | undefined,
  scale?: number,
): string => {
  if (typeof value === 'string' && scale !== undefined) {
    const exact = formatExactDecimal(value, scale, scale);
    if (exact !== null) return exact;
  }
  const v = toNumber(value);
  return new Intl.NumberFormat('en-US', {
    minimumFractionDigits: scale ?? 0,
    maximumFractionDigits: scale ?? 6,
  }).format(v);
};
