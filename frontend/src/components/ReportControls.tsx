import { formatDate } from '../utils/dates';
import { columnScale, formatCurrency, formatQuantity, moneyDigits } from '../utils/formatters';
import { quarterPresets, isoDate } from '../utils/reportWindow';
import type { ReportWindow } from '../utils/reportWindow';
import type { ReportErrorBody, ReportRow, TaxReport } from '../types';

interface ReportControlsProps {
  window: ReportWindow;
  onWindowChange: (window: ReportWindow) => void;
  /**
   * Whether the report also carries the lots still open at the window's end (`OPEN_LOT`).
   * False is the default: the realized kinds are what a tax report is about, and the open
   * lots are marked at a market close, which is a different measure.
   */
  includeOpenLots: boolean;
  onIncludeOpenLotsChange: (include: boolean) => void;
  /** The `format=csv` URL for the current selection; empty while there is no window to export. */
  csvHref: string;
  onRetry: () => void;
  /**
   * The loaded payload. Accepted because the tab owns one report and hands the same payload
   * to both exports of this module, but nothing here reads a figure from it: every figure it
   * carries is rendered by `TaxReportTable`, and the window these controls show is the
   * selection, not the payload's echo of it.
   */
  report: TaxReport | null;
  error: ReportErrorBody | null;
  loading: boolean;
  /** Injected so the preset rule is testable against a named date, not the suite's clock. */
  today?: Date;
}

/**
 * The report tab's window controls, the download link and the error surface.
 *
 * The lists in a 422 are capped server-side (20 symbols, 10 rate pairs) with no `truncated`
 * flag; truncation is `total > listed`, and the count of what was omitted is printed on the
 * same line as the names. A capped list shown without its count reads as the whole list,
 * which is a lie to the person reconciling the window.
 */
export default function ReportControls(props: ReportControlsProps) {
  const { window, onWindowChange, includeOpenLots, onIncludeOpenLotsChange, csvHref, onRetry, error, loading, today = new Date() } = props;
  const omittedPrices = error ? error.missing_prices_total - error.missing_prices.length : 0;
  const omittedRates = error ? error.missing_rates_total - error.missing_rates.length : 0;
  const nothingMissing = error !== null
    && error.missing_prices.length === 0 && error.missing_rates.length === 0;

  return (
    <section className="glass-card" style={{ padding: '20px', marginBottom: '20px' }}>
      <div style={{ display: 'flex', gap: '16px', flexWrap: 'wrap', alignItems: 'flex-end' }}>
        <div className="form-group" style={{ marginBottom: 0 }}>
          <label htmlFor="report-from">From</label>
          <input
            id="report-from"
            type="date"
            className="form-control"
            value={window.from}
            max={isoDate(today)}
            onChange={(e) => onWindowChange({ ...window, from: e.target.value })}
          />
        </div>
        <div className="form-group" style={{ marginBottom: 0 }}>
          <label htmlFor="report-to">To</label>
          <input
            id="report-to"
            type="date"
            className="form-control"
            value={window.to}
            max={isoDate(today)}
            onChange={(e) => onWindowChange({ ...window, to: e.target.value })}
          />
        </div>
        {quarterPresets(today).map(({ label, window: presetWindow, available, clamped }) => (
          <button
            key={label}
            type="button"
            className="btn btn-secondary"
            disabled={!available}
            title={available ? (clamped ? `${label} runs to ${presetWindow.to}, today: the rest of the quarter has not happened yet` : undefined) : `${label} has not started yet`}
            onClick={() => onWindowChange(presetWindow)}
          >
            {label}
          </button>
        ))}
        {/* The row selection. A checkbox rather than a `<select multiple>` because exactly one
            axis is meaningful -- the realized kinds, or those plus the lots still open at the
            window's end -- and a control that let a user tick `UNMATCHED` off would let them
            hide the only row saying part of a sale had no cost basis. It drives the fetch and
            the download link together: the file and the table are one selection. */}
        <div className="form-group" style={{ marginBottom: 0 }}>
          <label htmlFor="report-open-lots" title="Lots still holding quantity at the window's end, marked at that date. Not realized gains: nothing here is taxable in the window.">
            <input
              id="report-open-lots"
              type="checkbox"
              checked={includeOpenLots}
              onChange={(e) => onIncludeOpenLotsChange(e.target.checked)}
            />{' '}
            Show open lots (unrealized)
          </label>
        </div>
        {/* An anchor, not a fetch: the bytes the route produced reach the disk unchanged, and
            the session cookie rides along because `/api` is same-origin. Rendered only with a
            window, because `?format=csv` without one is a 422 naming `format`. */}
        {csvHref !== '' && (
          <a data-testid="download-csv" className="btn btn-primary" href={csvHref}>
            Download CSV
          </a>
        )}
      </div>

      {error && (
        <div data-testid="report-error" role="alert" className="glass-card" style={{ marginTop: '16px' }}>
          {error.missing_prices.length > 0 && (
            <p>
              {`No price for ${error.missing_prices.join(', ')}`}
              {omittedPrices > 0 ? ` and ${omittedPrices} more` : ''}
            </p>
          )}
          {error.missing_rates.length > 0 && (
            <p>
              {`No rate for ${error.missing_rates.map((r) => `${r.from}→${r.to}`).join(', ')}`}
              {omittedRates > 0 ? ` and ${omittedRates} more` : ''}
            </p>
          )}
          {nothingMissing && <p>{error.error}</p>}
          {/* Two different 422s land here and only one of them is the window's fault.
              When the server named missing symbols or pairs, the price or rate is not there
              and the strategy cannot conjure it. A missing *price* is the one exception:
              widen the window past the sale and the position is flat, and a flat position
              needs no close. The copy says so -- prices only, because a wider window never
              supplies a missing pair rate. */}
          {error.retryable ? (
            <button className="btn btn-secondary" onClick={onRetry}>Try again</button>
          ) : nothingMissing ? (
              <p>
                The dates or the strategy have to change before this can be answered. The strategy
                and its threshold are set on the Holdings &amp; Tax lots tab, not here.
              </p>
            ) : (
              <p>
                There is no price or rate for what is listed above on or before the window&apos;s
                end. Changing the strategy will not produce it
                {error.missing_prices.length > 0
                  ? ', but widening the window past a sale can, because a position sold before the window\'s end needs no close.'
                  : '.'}
              </p>
            )}
        </div>
      )}

      {loading && <p style={{ color: 'var(--text-secondary)', marginTop: '16px' }}>Loading the report…</p>}
    </section>
  );
}

/** The per-row cells each `row_type` owns. Never a sum: every figure comes from the payload. */
function cells(row: ReportRow) {
  switch (row.row_type) {
    case 'SOLD_LOT':
      // The per-lot figures. `realized_pnl` is that sell's whole P&L and repeats on every lot
      // row of the sell, so it is deliberately not the number in this cell. Both dates are
      // shown: the sale's date and the purchase date of the lot it consumed.
      return { sellDate: row.sell_date, buyDate: row.buy_date, qty: row.lot_matched_qty, value: row.lot_proceeds, gain: row.lot_pnl };
    case 'OPEN_LOT':
      return { sellDate: null, buyDate: row.buy_date, qty: row.remaining_qty, value: row.market_value, gain: row.unrealized_gain_loss };
    case 'UNMATCHED':
      // No money exists for this row, and an em dash is what the null means.
      return { sellDate: row.sell_date, buyDate: null, qty: row.unmatched_qty, value: null, gain: null };
  }
}

function portfolioLabel(id: number | null, name: string | null): string {
  return id == null || name == null ? '—' : `${name} (#${id})`;
}

function TotalFigure(
  { testId, label, value, currency }: { testId: string; label: string; value: string; currency: string },
) {
  return (
    <div>
      <div style={{ fontSize: '0.75rem', color: 'var(--text-muted)', fontWeight: 600 }}>{label}</div>
      <strong data-testid={testId}>{formatCurrency(value, currency)}</strong>
    </div>
  );
}

/**
 * The report itself: the run context, the payload's five totals, and one row per entry in
 * `report.rows`.
 *
 * Nothing here adds, averages or subtracts. The payload is the only source of every figure
 * on the screen, including the ones a careless renderer would recompute from the rows --
 * `row.lot_pnl` over the SOLD_LOT rows of one asset sums to that asset's
 * `realized_in_window`, but the server has already done that addition and printed it in
 * `report.totals`, so summing here would produce a second, subtly different number.
 */
export function TaxReportTable({ report }: { report: TaxReport }) {
  const { context, totals, rows } = report;
  const currency = context.base_currency;
  // Whether this payload carries the open lots, read from the server's own echo rather than
  // inferred from `rows`: a selection with no open lots and a position that is flat produce
  // the same empty row set, and only `context.kinds` tells them apart. When they are not
  // selected the three end-of-window figures are hidden, because on a realized-only report
  // "Unrealized at end" invites exactly the reading this selection exists to prevent. The
  // payload still carries them, and so does every CSV row's `asset_*` columns; this is
  // visibility, not arithmetic. Same rule for "Price as of": a selection without `OPEN_LOT`
  // resolves no close, so every cell would be an em dash and the column would be a heading
  // over nothing.
  const showsOpenLots = context.kinds.includes('OPEN_LOT');
  // The cells are built once for every row, then the figure columns are measured over all of
  // them, before any row is printed. A column cannot decide its own scale cell by cell: the
  // scale is a property of the column, and it has to be settled from every row at once. See
  // `columnScale` for why a fixed constant is wrong in both directions.
  const cellRows = rows.map(cells);
  const qtyScale = columnScale(cellRows.map((c) => c.qty));
  const valueDigits = moneyDigits(context.base_currency, cellRows.map((c) => c.value));
  const gainDigits = moneyDigits(context.base_currency, cellRows.map((c) => c.gain));
  // `requested_from` is null when the portfolio holds no transaction on or before `to`
  // (`api_routes/analytics.rs:839`, `schemas.rs:318-323`); the route's own CSV prints
  // "inception" for that case (`analytics.rs:102`), so the screen says the same word.
  const appliedFrom = context.requested_from ?? 'inception';

  let runContext = `${context.portfolio_name} · ${currency} · ${context.strategy}`;
  if (context.strategy === 'HYBRID') runContext += ` (threshold ${context.threshold_days}d)`;
  runContext += ` · ${appliedFrom} → ${context.requested_to}`;
  runContext += ` · ${context.splits_note}`;

  return (
    <>
      <p
        data-testid="report-context"
        style={{ color: 'var(--text-secondary)', fontSize: '0.875rem', marginBottom: '16px' }}
      >
        {runContext}
      </p>

      <div
        className="glass-card"
        style={{ padding: '20px', marginBottom: '20px', display: 'flex', gap: '32px', flexWrap: 'wrap' }}
      >
        <TotalFigure testId="total-realized-in-window" label="Realized in window" value={totals.realized_in_window} currency={currency} />
        <TotalFigure testId="total-realized-cumulative" label="Realized since inception" value={totals.realized_cumulative} currency={currency} />
        {showsOpenLots && (
          <>
            {/* `?? '—'` and not a zero: the payload states the mark as null when it was not
                asked for, and this block only renders when it was. Reaching the fallback means
                a server that answered open lots without marks, which is a payload bug worth
                showing rather than papering over with 0. */}
            <TotalFigure testId="total-unrealized-at-end" label="Unrealized at end" value={totals.unrealized_at_end ?? '—'} currency={currency} />
            <TotalFigure testId="total-market-value" label="Market value at end" value={totals.market_value ?? '—'} currency={currency} />
            <TotalFigure testId="total-cost-basis" label="Cost basis at end" value={totals.cost_basis} currency={currency} />
          </>
        )}
      </div>

      <div className="data-table-container">
        <table className="data-table">
          <thead>
            <tr>
              <th>Symbol</th><th>Kind</th><th>Sell Date</th><th>Buy Date</th>
              <th>Sell portfolio</th><th>Buy portfolio</th>
              <th className="num">Quantity</th><th className="num">Value</th><th className="num">Gain/Loss</th>
              {showsOpenLots && <th>Price as of</th>}
            </tr>
          </thead>
          <tbody>
            {cellRows.map((c, i) => {
              const row = rows[i];
              return (
                <tr key={`${row.row_type}-${row.symbol}-${i}`}>
                  <td>{row.symbol}</td>
                  <td>{row.row_type}</td>
                  {/* Date-only via `formatDate`: the payload sends a timestamp at UTC midnight,
                      whose time part is noise in a tax-date column and whose local-zone rendering
                      would shift the day.

                      The CSV keeps the raw RFC3339 token (`report_csv.rs:148`, `:160`), so the
                      screen and the file print two strings for one field. That is the display
                      contract the report payload already states (`types.ts:160-170`): the file is
                      the artifact and the screen quantises. What has to agree is the *day*, and it
                      does -- both take it from the payload's own UTC token, and neither re-derives
                      it in the browser's zone. */}
                  <td>{formatDate(c.sellDate)}</td>
                  <td>{formatDate(c.buyDate)}</td>
                  <td>{portfolioLabel(row.sell_provenance_portfolio_id, row.sell_provenance_portfolio_name)}</td>
                  <td>{portfolioLabel(row.buy_provenance_portfolio_id, row.buy_provenance_portfolio_name)}</td>
                  <td className="num">{c.qty == null ? '—' : formatQuantity(c.qty, qtyScale)}</td>
                  {/* A null money cell is an em dash, never a formatted zero. */}
                  {/* `== null`, not `=== null`: a key that is absent entirely must read as unknown, not as a formatted zero. */}
                  <td className="num">{c.value == null ? '—' : formatCurrency(c.value, currency, valueDigits)}</td>
                  <td className="num">{c.gain == null ? '—' : formatCurrency(c.gain, currency, gainDigits)}</td>
                  {showsOpenLots && (
                    <td data-testid={`row-${i}-price-date`}>{row.price_date_used ?? '—'}</td>
                  )}
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </>
  );
}
