import { toNumber } from './decimal';

/**
 * Base currencies that are not ISO 4217 and have no `Intl` symbol. `Intl` accepts any
 * three-letter-looking code — `new Intl.NumberFormat('en-US', {currency: 'BTC'})` prints
 * `BTC 123,456.78` rather than throwing — so this map is a display decision, not a crash
 * guard. The crash guard is the `catch` in both formatters below, and it is not theoretical:
 * `portfolios.base_currency` is `TEXT NOT NULL DEFAULT 'USD'` with no CHECK
 * (`backend_rust/migrations/0001_init.sql:45`), and `Intl` throws `RangeError` for `''`,
 * `'us'`, `'EURO'` and `'123'`.
 */
const CRYPTO_SYMBOLS: Record<string, string> = {
  'BTC': '₿',
  'ETH': 'Ξ',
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

export const formatCurrency = (value: string | number | null | undefined, currencyCode: string = 'USD'): string => {
  const v = toNumber(value);
  const code = orUsd(currencyCode);

  if (CRYPTO_SYMBOLS[code]) {
    // Up to 8, and no fixed minimum. Eight is the satoshi, so nothing is rounded away; a
    // fixed minimum of 8 was tried and rejected -- it is BTC's unit and nobody else's (ETH
    // is 18, SOL 9), and it printed a plain `1,234.5` as `1,234.50000000`.
    //
    // 'en-US' is named rather than inherited, for the reason `formatQuantity` gives: left to
    // the browser, a German reader's grouping separator is a full stop and the figure reads
    // differently in every window. The non-crypto path below already names it.
    return `${CRYPTO_SYMBOLS[code]} ${v.toLocaleString('en-US', { minimumFractionDigits: 2, maximumFractionDigits: 8 })}`;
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
 * It inherits `CRYPTO_SYMBOLS` and it inherits the fallback, for the reason in that comment:
 * a junk `base_currency` reaching a tick formatter would take the whole dashboard down,
 * not just the axis.
 */
export const formatCurrencyCompact = (value: string | number | null | undefined, currencyCode: string = 'USD'): string => {
  const v = toNumber(value);
  const code = orUsd(currencyCode);

  if (CRYPTO_SYMBOLS[code]) {
    return `${CRYPTO_SYMBOLS[code]} ${new Intl.NumberFormat('en-US', COMPACT).format(v)}`;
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
 * 0 dp, EUR 2 dp, and BTC/ETH up to 8. Use this only where the currency is stated nearby; a
 * figure on its own screen still needs `formatCurrency`.
 */
export const formatAmount = (value: string | number | null | undefined, currencyCode: string = 'USD'): string => {
  const v = toNumber(value);
  const code = orUsd(currencyCode);

  if (CRYPTO_SYMBOLS[code]) {
    // Up to 8, no fixed minimum -- see `formatCurrency`. A fixed scale here would pad a
    // whole-number holding out to eight zeros.
    return new Intl.NumberFormat('en-US', {
      minimumFractionDigits: 2,
      maximumFractionDigits: 8,
    }).format(v);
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
 * A share count, printed the same way in every browser.
 *
 * `toLocaleString(undefined, …)` takes the *browser's* locale, so `1000` printed `1,000` in
 * en-US and `1.000` in de-DE — on a statement an adviser reconciles against the CSV export,
 * where the same figure is `1000`. That is the argument `dates.ts` makes about
 * `toLocaleDateString()`, and the same fix: name the locale instead of inheriting it. Money
 * already goes through `Intl.NumberFormat('en-US', …)` above, so this is the convention the
 * file had, not a new one.
 *
 * `minimumFractionDigits: 0` is deliberate: a whole holding prints `10`, not `10.000000`.
 */
export const formatQuantity = (
  value: string | number | null | undefined,
  maximumFractionDigits: number = 6,
): string => {
  const v = toNumber(value);
  return new Intl.NumberFormat('en-US', {
    minimumFractionDigits: 0,
    maximumFractionDigits,
  }).format(v);
};
