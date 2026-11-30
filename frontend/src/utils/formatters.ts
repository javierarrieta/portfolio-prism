import { toNumber } from './decimal';

/**
 * Base currencies that are not ISO 4217 and have no `Intl` symbol. `Intl` accepts any
 * three-letter-looking code — `new Intl.NumberFormat('en-US', {currency: 'BTC'})` prints
 * `BTC 123,456.78` rather than throwing — so this map is a display decision, not a crash
 * guard. The crash guard is the `catch` below, and it is not theoretical:
 * `portfolios.base_currency` is `TEXT NOT NULL DEFAULT 'USD'` with no CHECK
 * (`backend_rust/migrations/0001_init.sql:45`), and `Intl` throws `RangeError` for `''`,
 * `'us'`, `'EURO'` and `'123'`.
 */
const CRYPTO_SYMBOLS: Record<string, string> = {
  'BTC': '₿',
  'ETH': 'Ξ',
};

export const formatCurrency = (value: string | number | null | undefined, currencyCode: string = 'USD'): string => {
  const v = toNumber(value);

  if (CRYPTO_SYMBOLS[currencyCode]) {
    return `${CRYPTO_SYMBOLS[currencyCode]} ${v.toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 8 })}`;
  }

  try {
    return new Intl.NumberFormat('en-US', {
      style: 'currency',
      currency: currencyCode,
    }).format(v);
  } catch {
    return `${currencyCode} ${v.toLocaleString(undefined, { minimumFractionDigits: 2, maximumFractionDigits: 2 })}`;
  }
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
  const options = { notation: 'compact' as const, maximumFractionDigits: 1 };

  if (CRYPTO_SYMBOLS[currencyCode]) {
    return `${CRYPTO_SYMBOLS[currencyCode]} ${new Intl.NumberFormat('en-US', options).format(v)}`;
  }

  try {
    return new Intl.NumberFormat('en-US', { style: 'currency', currency: currencyCode, ...options }).format(v);
  } catch {
    return `${currencyCode} ${new Intl.NumberFormat('en-US', options).format(v)}`;
  }
};

export const formatPercent = (value: string | number | null | undefined): string => {
  const v = toNumber(value);
  return `${v >= 0 ? '+' : ''}${(v * 100).toFixed(2)}%`;
};
