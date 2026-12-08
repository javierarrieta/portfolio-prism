import type { ColumnMapping, CsvValidationRow } from '../types/csv';
import { isinProblem } from './isinValidator';

interface DateFormat {
  regex: RegExp;
  parse: (s: string) => Date;
}

const DATE_FORMATS: DateFormat[] = [
  { regex: /^\d{4}-\d{2}-\d{2}$/, parse: (s) => new Date(s + 'T00:00:00Z') },
  { regex: /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}$/, parse: (s) => new Date(s.replace(' ', 'T') + ':00Z') },
  { regex: /^\d{2}\/\d{2}\/\d{4}$/, parse: (s) => {
    const parts = s.split('/');
    const first = parseInt(parts[0], 10);
    if (first > 12) {
      return new Date(`${parts[2]}-${parts[1]}-${parts[0]}T00:00:00Z`);
    }
    return new Date(`${parts[2]}-${parts[0]}-${parts[1]}T00:00:00Z`);
  }},
  { regex: /^\d{2}\/\d{2}\/\d{4} \d{2}:\d{2}$/, parse: (s) => {
    const [datePart, timePart] = s.split(' ');
    const parts = datePart.split('/');
    const first = parseInt(parts[0], 10);
    if (first > 12) {
      return new Date(`${parts[2]}-${parts[1]}-${parts[0]}T${timePart}:00Z`);
    }
    return new Date(`${parts[2]}-${parts[0]}-${parts[1]}T${timePart}:00Z`);
  }},
];

function isValidDate(dateStr: string): boolean {
  const trimmed = dateStr.trim();
  if (!trimmed) return false;
  return DATE_FORMATS.some((fmt) => fmt.regex.test(trimmed) && !isNaN(fmt.parse(trimmed).getTime()));
}

function parseDate(dateStr: string): Date | null {
  const trimmed = dateStr.trim();
  for (const fmt of DATE_FORMATS) {
    if (fmt.regex.test(trimmed)) {
      const d = fmt.parse(trimmed);
      if (!isNaN(d.getTime())) return d;
    }
  }
  return null;
}

function validateDate(
  dateStr: string,
  row: number
): CsvValidationRow[] {
  const errors: CsvValidationRow[] = [];

  if (!dateStr || !dateStr.trim()) {
    errors.push({ row, field: 'date', message: 'Date is required' });
    return errors;
  }

  if (!isValidDate(dateStr)) {
    errors.push({ row, field: 'date', message: `Invalid date format: "${dateStr}"` });
    return errors;
  }

  const parsed = parseDate(dateStr);
  if (parsed) {
    const year = parsed.getUTCFullYear();
    if (year < 1900 || year > 2100) {
      errors.push({ row, field: 'date', message: `Date year ${year} out of range (1900-2100)` });
    }
  }

  return errors;
}

function validateSymbol(
  symbol: string,
  row: number
): CsvValidationRow[] {
  const errors: CsvValidationRow[] = [];

  if (!symbol || !symbol.trim()) {
    errors.push({ row, field: 'symbol', message: 'Symbol is required' });
  }

  return errors;
}

function validateType(
  typeStr: string,
  row: number
): CsvValidationRow[] {
  const errors: CsvValidationRow[] = [];

  if (!typeStr || !typeStr.trim()) {
    errors.push({ row, field: 'type', message: 'Type is required' });
    return errors;
  }

  const upper = typeStr.trim().toUpperCase();
  if (upper !== 'BUY' && upper !== 'SELL' && upper !== 'SPLIT') {
    errors.push({ row, field: 'type', message: `Invalid type "${typeStr}", must be BUY, SELL or SPLIT` });
  }

  return errors;
}

/**
 * Fold thousands separators and decimal commas into a plain dot-decimal, or return
 * `null` when the cell cannot be read either way.
 *
 * The old code stripped every comma. That is not a simplification, it is a
 * corruption: `1,50` — one and a half, in the convention most European broker
 * exports use — became `150`. A hundredfold error on a cost-basis figure, applied
 * silently, on the row the tax engine will later trust. `1.234,56` became `123456`.
 *
 * Position decides this, not locale:
 *
 * - A comma with exactly three digits after it, and nothing after those, is a
 *   thousands separator: `1,500` → `1500`.
 * - A comma with one, two, or four-or-more digits after it cannot be a group of
 *   three, so it is a decimal comma: `1,50` → `1.5`, `1,5000` → `1.5`.
 * - When both `.` and `,` appear, the **later** one is the decimal separator.
 *
 * The **head** — everything before the decimal separator — is then either plain
 * digits, or groups of three separated by the separator that is *not* the decimal
 * one. One separator never does both jobs:
 *
 * | head | decimal separator | read |
 * |---|---|---|
 * | `1234` | `,` | plain digits → `1234,56` = `1234.56` |
 * | `1.234` | `,` | grouped by `.` → `1.234,56` = `1234.56` |
 * | `1,500` | `.` | grouped by `,` → `1,500.25` = `1500.25` |
 * | `1,500` | `,` | `,` is already the decimal separator → refused |
 * | `1234` | `.` | plain digits → `1234.56` = `1234.56` |
 *
 * The plain-digits arm is not a looseness, and the `{1,3}` leading-group rule it
 * replaces was the bug: a head with no separator has no grouping to be wrong
 * about, and `1234,56` is exactly what a European export looks like when the
 * broker emits no thousands separator — DEGIRO, Scalable Capital and Trade
 * Republic all write amounts that way. Requiring a leading group of one to three
 * digits refused that common case while still accepting `1,500,25`, which is
 * illegal under both conventions. Strictness aimed at the wrong side of the rule.
 *
 * `1,500` is the one shape where both readings are legal. It keeps the reading it
 * has always had, because that is the status quo and the overwhelmingly common
 * intent — and because changing it silently would be the same mistake this fixes.
 *
 * Refused rather than guessed: `12,34,567`, `1,5.25`, `1234,567`, `,5`.
 *
 * `1234,567` is the deliberate one, and the one likely to be "fixed" later. Its
 * three-digit tail takes the thousands reading — the same rule that keeps `1,500`
 * at `1500` — and `1234` is not a legal leading group, so no legal thousands
 * spelling of it exists. Reading it as `1234.567` instead would let the tail's
 * length decide one way here and the other way in `1,500`, which is a coin toss
 * dressed as a rule. Refuse it. Refusing is the right default for money: a refused
 * row is shown with a message naming it, while a misread row is shown as a
 * plausible, wrong portfolio, and nothing downstream can tell the difference.
 */
function resolveSeparators(value: string): string | null {
  if (!value) return null;
  const negative = value.startsWith('-');
  // A leading `+` carries no information, and `parseFloat` always accepted it, so
  // refusing one here would be a new rejection rather than a fixed one.
  const signed = negative || value.startsWith('+');
  const body = signed ? value.slice(1) : value;
  if (!body) return null;

  let out: string;
  if (!body.includes(',')) {
    // No comma: leave it alone and let parseFloat do what it has always done with it.
    out = body;
  } else {
    const lastDot = body.lastIndexOf('.');
    const lastComma = body.lastIndexOf(',');

    // Where is the decimal separator? With both present it is whichever comes
    // later. With commas only, a three-digit tail means there is none at all.
    let decPos: number;
    if (lastDot >= 0) {
      decPos = Math.max(lastDot, lastComma);
    } else {
      decPos = /^\d{3}$/.test(body.slice(lastComma + 1)) ? -1 : lastComma;
    }

    if (decPos === -1) {
      // Every comma is a thousands separator, so every group after the first must
      // be three digits. `12,34,567` fails here instead of becoming `1234567`.
      if (!/^\d{1,3}(,\d{3})*$/.test(body)) return null;
      out = body.replace(/,/g, '');
    } else {
      const tail = body.slice(decPos + 1);
      const head = body.slice(0, decPos);
      if (!/^\d+$/.test(tail)) return null;
      // Which separator may group the head depends on which one `decPos` landed on,
      // so this one cannot be a literal: `.` groups when the decimal separator is
      // `,`, and `,` groups when it is `.`. Either the head is plain digits, or it
      // is a leading group of one to three and then groups of exactly three.
      const group = body[decPos] === ',' ? '.' : ',';
      if (!new RegExp('^(?:\\d+|\\d{1,3}(?:\\' + group + '\\d{3})+)$').test(head)) {
        return null;
      }
      out = head.replace(/[.,]/g, '') + '.' + tail;
    }
  }

  // The caps are checked on the normalised form, after separators are gone, so
  // `1.234.567,89` (a European thousands grouping) is measured as 7 digits and not as 9.
  // Without this line a 16-decimal-place cell passes the browser, is refused by
  // `strict_decimal_json`, and costs the user a failed import row for a number that looked
  // fine in the preview — the exact failure this function's doc comment names.
  if (!withinDecimalCaps(out)) return null;

  return negative ? `-${out}` : out;
}

/**
 * A decimal in the form the API accepts.
 *
 * Deliberately narrower than `parseFloat`. The backend's `strict_decimal_json`
 * refuses anything it cannot name, so a cell that parses here and is then refused
 * there costs the user a failed import row and a round trip. Exponent form is
 * excluded for that reason: `1e3` is a number to `parseFloat` and is not a
 * decimal string.
 */
const DECIMAL_ONLY = /^-?\d+(\.\d+)?$/;

/**
 * Fractional digits the API accepts. Mirrors `MAX_DECIMAL_SCALE` in
 * `backend_rust/src/db_types.rs`; the two are pinned to the same number by
 * `csvValidator.test.ts` because a cell that clears this file and is refused by the
 * backend is exactly the round trip this function exists to prevent.
 */
export const MAX_DECIMAL_SCALE = 12;

/**
 * Total digits — integer plus fraction together — the API accepts. Mirrors
 * `MAX_DECIMAL_PRECISION`, which the backend applies as a **total**, not as an integer-part
 * bound. `rust_decimal` holds 28 significant digits and no more is representable, so a
 * longer value is not merely refused, it cannot round-trip.
 */
export const MAX_DECIMAL_DIGITS = 28;

/**
 * True when `value` (already normalised, no sign, no separators) is inside both caps.
 * Same rule as `is_canonical_decimal`, same order of checks.
 */
export function withinDecimalCaps(value: string): boolean {
  const dot = value.indexOf('.');
  const intDigits = dot === -1 ? value : value.slice(0, dot);
  const fracDigits = dot === -1 ? '' : value.slice(dot + 1);
  if (fracDigits.length > MAX_DECIMAL_SCALE) return false;
  if (intDigits.length + fracDigits.length > MAX_DECIMAL_DIGITS) return false;
  return true;
}

/**
 * Parse one CSV cell into the exact decimal string that will be sent to the API,
 * or `null` if the cell is not a decimal.
 *
 * No binary float is involved, and that is the entire point. `parseFloat` is how
 * `9.99` became a value the tax engine could not trust; routing the write path
 * back through a float would reintroduce at the boundary exactly what the string
 * transport exists to prevent. The cell is cleaned, matched, and canonicalized as
 * text.
 *
 * Currency symbols and whitespace are stripped here. The comma is deliberately
 * left in for `resolveSeparators`, which decides by **position** whether it is a
 * thousands separator or a decimal comma — see its comment for the rule and for
 * why a blind strip was a corruption rather than a simplification.
 *
 * The two steps compose rather than overlap: `resolveSeparators` guarantees its
 * output is `[-]digits[.digits]` or nothing at all, so `DECIMAL_ONLY` is left to
 * reject only what it exists to reject — exponent form, stray characters, a bare
 * sign. `.5` reaches here unchanged and is refused here, as it always was. A leading
 * `+` does not: `resolveSeparators` strips it (it carries no information, and it has
 * always been accepted), so `+1.5` arrives as `1.5` and passes.
 */
export function parseDecimal(val: string): string | null {
  const cleaned = (val ?? '').replace(/[$€£¥₹\s]/g, '');
  const resolved = resolveSeparators(cleaned);
  if (resolved === null) return null;
  if (!DECIMAL_ONLY.test(resolved)) return null;

  const negative = resolved.startsWith('-');
  const body = negative ? resolved.slice(1) : resolved;
  const [intPart, fracPart] = body.split('.');
  const int = intPart.replace(/^0+/, '') || '0';
  const frac = fracPart ? fracPart.replace(/0+$/, '') : '';
  const out = frac ? `${int}.${frac}` : int;
  // `-0` is the same number as `0` and would otherwise make two identical rows
  // look different to the import dedup key.
  return negative && out !== '0' ? `-${out}` : out;
}

function validateQuantity(
  qtyStr: string,
  row: number
): CsvValidationRow[] {
  const errors: CsvValidationRow[] = [];

  if (!qtyStr || !qtyStr.trim()) {
    errors.push({ row, field: 'quantity', message: 'Quantity is required' });
    return errors;
  }

  const val = parseDecimal(qtyStr);
  if (val === null) {
    errors.push({ row, field: 'quantity', message: `Invalid quantity: "${qtyStr}"` });
    return errors;
  }

  // `Number()` here is for the sign test only; the value that gets stored is the
  // exact string. Sign and zero survive the conversion, magnitude does not.
  if (Number(val) <= 0) {
    errors.push({ row, field: 'quantity', message: `Quantity must be positive, got ${val}` });
  }

  return errors;
}

function validatePrice(
  priceStr: string,
  row: number
): CsvValidationRow[] {
  const errors: CsvValidationRow[] = [];

  if (!priceStr || !priceStr.trim()) {
    errors.push({ row, field: 'price', message: 'Price is required' });
    return errors;
  }

  const val = parseDecimal(priceStr);
  if (val === null) {
    errors.push({ row, field: 'price', message: `Invalid price: "${priceStr}"` });
    return errors;
  }

  if (Number(val) < 0) {
    errors.push({ row, field: 'price', message: `Price must be positive or zero, got ${val}` });
  }

  return errors;
}

function validateFee(
  feeStr: string | undefined,
  row: number
): CsvValidationRow[] {
  const errors: CsvValidationRow[] = [];

  if (!feeStr || !feeStr.trim()) {
    return errors;
  }

  const val = parseDecimal(feeStr);
  if (val === null) {
    errors.push({ row, field: 'fee', message: `Invalid fee: "${feeStr}"` });
    return errors;
  }

  if (Number(val) < 0) {
    errors.push({ row, field: 'fee', message: `Fee must be non-negative, got ${val}` });
  }

  return errors;
}

/**
 * The venue cell, checked for the one thing this browser can know: ISO 10383 MICs are
 * four alphanumerics. A missing venue is "the statement did not say", not an error.
 *
 * The server's table is the authority on which MICs it can resolve, so a well-formed code
 * outside it is still refused there — but the shape check is what catches the common case
 * this column actually holds in a broker export: an exchange *name* (`Frankfurt`,
 * `NASDAQ`) or OpenFIGI's own code (`GY`). Sending one of those made the resolve preview
 * answer `400` for the whole file, and every create answer `400` for its row, on a CSV that
 * imported fine before the column was auto-detected.
 */
function validateExchange(
  exchangeStr: string,
  row: number
): CsvValidationRow[] {
  const errors: CsvValidationRow[] = [];
  const trimmed = exchangeStr.trim();
  if (!trimmed) {
    return errors;
  }
  if (!/^[A-Za-z0-9]{4}$/.test(trimmed)) {
    errors.push({
      row,
      field: 'exchange',
      message: `Invalid exchange: "${trimmed}" is not an ISO 10383 MIC (four letters). Leave the Exchange column unmapped if the file does not carry one.`,
    });
  }
  return errors;
}

function validateIsin(
  isinStr: string,
  row: number
): CsvValidationRow[] {
  const errors: CsvValidationRow[] = [];

  const trimmed = isinStr.trim();
  // A missing ISIN is "the statement did not say", not a refusal. A present-but-invalid
  // ISIN would be refused by the write path with a 400, so it is flagged here instead.
  if (!trimmed) {
    return errors;
  }

  if (isinProblem(trimmed) !== null) {
    errors.push({ row, field: 'isin', message: `Invalid ISIN: "${trimmed}"` });
  }

  return errors;
}

export interface ValidatedRow {
  row: number;
  date: string;
  symbol: string;
  type: 'BUY' | 'SELL' | 'SPLIT';
  /**
   * Decimal strings, not numbers. These are posted to the API verbatim, and the
   * API takes money as an exact decimal string; a `number` here would mean the
   * value had already been through a binary float before it was ever sent.
   */
  quantity: string;
  price: string;
  fee: string;
  /**
   * The identifiers the resolution preview and the create path send. Both may be
   * empty: a statement that never printed an ISIN or a venue is ordinary, and an
   * empty value means "the statement did not say" rather than a validation error.
   */
  isin: string;
  exchange: string;
  errors: CsvValidationRow[];
}

export interface ValidationReport {
  valid: boolean;
  totalRows: number;
  validRows: number;
  errorRows: CsvValidationRow[];
  unknownSymbols: string[];
  validatedRows: ValidatedRow[];
}

export function validateCsvRow(
  rowData: Record<string, string>,
  columnMapping: ColumnMapping,
  rowNum: number,
  constants: Record<string, string> = {}
): ValidatedRow {
  const getMapped = (field: string): string | undefined => {
    for (const [idx, mappedField] of Object.entries(columnMapping)) {
      if (mappedField === field) {
        const keys = Object.keys(rowData);
        const key = keys[parseInt(idx, 10)];
        if (key !== undefined) return rowData[key];
      }
    }
    return constants[field];
  };

  const dateRaw = getMapped('date') ?? '';
  const symbolRaw = getMapped('symbol') ?? '';
  const typeRaw = getMapped('type') ?? '';
  const qtyRaw = getMapped('quantity') ?? '';
  const priceRaw = getMapped('price') ?? '';
  const feeRaw = getMapped('fee');
  const isinRaw = getMapped('isin') ?? '';
  const exchangeRaw = getMapped('exchange') ?? '';

  const allErrors: CsvValidationRow[] = [];

  allErrors.push(...validateDate(dateRaw, rowNum));
  allErrors.push(...validateSymbol(symbolRaw, rowNum));
  allErrors.push(...validateType(typeRaw, rowNum));
  allErrors.push(...validateQuantity(qtyRaw, rowNum));
  allErrors.push(...validatePrice(priceRaw, rowNum));
  allErrors.push(...validateFee(feeRaw, rowNum));
  allErrors.push(...validateIsin(isinRaw, rowNum));
  allErrors.push(...validateExchange(exchangeRaw, rowNum));

  const upperType = typeRaw.trim().toUpperCase();
  const normalizedType: 'BUY' | 'SELL' | 'SPLIT' = (upperType === 'SELL' ? 'SELL' : upperType === 'SPLIT' ? 'SPLIT' : 'BUY');

  const quantity = parseDecimal(qtyRaw) ?? '0';
  const price = parseDecimal(priceRaw) ?? '0';

  if (normalizedType === 'SPLIT' && !(Number(price) > 0)) {
    allErrors.push({ row: rowNum, field: 'price', message: 'SPLIT ratio denominator (shares before) must be positive' });
  }

  return {
    row: rowNum,
    date: dateRaw,
    symbol: symbolRaw.trim(),
    type: normalizedType,
    quantity,
    price,
    fee: normalizedType === 'SPLIT' ? '0' : (parseDecimal(feeRaw ?? '0') ?? '0'),
    isin: isinRaw.trim(),
    exchange: exchangeRaw.trim(),
    errors: allErrors,
  };
}

export function validateCsvFile(
  rows: Record<string, string>[],
  columnMapping: ColumnMapping,
  portfolioSymbols: string[],
  constants: Record<string, string> = {}
): ValidationReport {
  const allErrors: CsvValidationRow[] = [];
  const validatedRows: ValidatedRow[] = [];
  const unknownSymbols = new Set<string>();
  let validCount = 0;

  for (let i = 0; i < rows.length; i++) {
    const validated = validateCsvRow(rows[i], columnMapping, i + 1, constants);

    if (validated.errors.length > 0) {
      allErrors.push(...validated.errors);
    } else {
      validCount++;
    }

    const symbolUpper = validated.symbol.toUpperCase();
    if (symbolUpper && !portfolioSymbols.map((s) => s.toUpperCase()).includes(symbolUpper)) {
      unknownSymbols.add(symbolUpper);
    }

    validatedRows.push(validated);
  }

  return {
    valid: allErrors.length === 0,
    totalRows: rows.length,
    validRows: validCount,
    errorRows: allErrors,
    unknownSymbols: Array.from(unknownSymbols),
    validatedRows,
  };
}
