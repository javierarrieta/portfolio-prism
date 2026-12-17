import { formatAmount, formatCurrency, formatPercent, formatQuantity } from '../utils/formatters';
import type { Portfolio, TaxSummary } from '../types';
import { formatDate, formatDateTime } from '../utils/dates';

interface PortfolioStatementProps {
  taxSummary: TaxSummary;
  portfolio: Portfolio;
  fetchedAt: Date;
}

/* The Type column prints a display label, not the stored enum: MUTUAL_FUND is an internal
 * identifier rather than financial data, and at 11 unbreakable characters (`_` is not a
 * line-break opportunity) it was the widest token the table printed, so it alone decided whether
 * the row fit. The `??` fallback is load-bearing: AssetTaxSummary.asset_type is a plain string
 * (types.ts:53), so an AssetType this map has never seen still prints instead of blanking the
 * cell. PortfolioDetail.tsx still prints the raw enum on screen: different artifact, different
 * width budget, deliberately left alone. */
const ASSET_TYPE_LABEL: Record<string, string> = {
  STOCK: 'Stock', CRYPTO: 'Crypto', ETF: 'ETF', MUTUAL_FUND: 'Fund',
};
export default function PortfolioStatement(
  { taxSummary, portfolio, fetchedAt }: PortfolioStatementProps,
) {
  const currency = taxSummary.currency;
  const printDate = formatDate(new Date());
  const empty = taxSummary.assets.length === 0;

  // The run context names the summary currency because that is the currency every figure in
  // the statement is formatted in; `portfolio.currency` is a separate stored field and can
  // disagree after a restore. A populated statement keeps this line even without a strategy,
  // so the table's bare amounts are never left without a currency label. The empty-portfolio
  // response carries no strategy and no figures, so run-context is absent rather than
  // rendered with a dangling separator.
  let runContext: string | null = null;
  if (!empty) {
    runContext = `${portfolio.name} · ${currency}`;
    if (taxSummary.strategy) {
      runContext += ` · ${taxSummary.strategy}`;
      if (taxSummary.strategy === 'HYBRID' && taxSummary.threshold_days !== undefined) {
        runContext += ` (threshold ${taxSummary.threshold_days}d)`;
      }
    }
  }

  return (
    <section data-print="statement">
      <header>
        <h1>Portfolio Statement</h1>
        {runContext && <p data-testid="run-context">{runContext}</p>}
        <p data-testid="generated-at">Printed {printDate}</p>
        {!empty && (
          <p data-testid="data-at">Data fetched {formatDateTime(fetchedAt)} (UTC)</p>
        )}
      </header>

      {empty ? (
        <p data-testid="empty-note">No holdings in this portfolio on {printDate}.</p>
      ) : (
        <>
          <div className="statement-headline">
            <div>
              <span>Portfolio value</span>
              <strong data-testid="figure-value">
                {formatCurrency(taxSummary.total_portfolio_value, currency)}
              </strong>
            </div>
            <div>
              <span data-testid="label-realized">Realized P&L — cumulative since inception</span>
              <strong data-testid="figure-realized">
                {formatCurrency(taxSummary.total_realized_pnl, currency)}
              </strong>
            </div>
            <div>
              <span>Unrealized P&L — as of today</span>
              <strong data-testid="figure-unrealized">
                {formatCurrency(taxSummary.total_unrealized_pnl, currency)}
              </strong>
            </div>
          </div>

          {/* Money cells print bare amounts: the run-context line above already names the
            * currency, and repeating its symbol in five columns on every row was width pressure
            * behind the statement's silent-clipping ceiling. Headline cards keep the symbol. */}
          <div className="statement-table-container">
          <table className="data-table statement-table" data-testid="holdings">
            <thead>
              <tr>
                <th scope="col">Symbol</th><th scope="col">Type</th><th scope="col">Quantity</th>
                <th scope="col">Avg cost</th><th scope="col">Price</th>
                <th scope="col">Market value</th><th scope="col">Realized</th>
                <th scope="col">Unrealized</th><th scope="col">Unrealized ROI</th>
              </tr>
            </thead>
            <tbody>
              {taxSummary.assets.map((a) => (
                <tr key={`${a.symbol}-${a.asset_type}`}>
                  <td>{a.symbol}</td>
                  <td>{ASSET_TYPE_LABEL[a.asset_type] ?? a.asset_type}</td>
                  <td>{formatQuantity(a.current_shares)}</td>
                  <td>{formatAmount(a.average_cost, currency)}</td>
                  <td>{formatAmount(a.current_price, currency)}</td>
                  <td>{formatAmount(a.market_value, currency)}</td>
                  <td>{formatAmount(a.realized_pnl, currency)}</td>
                  <td>{formatAmount(a.unrealized_pnl, currency)}</td>
                  <td>{formatPercent(a.unrealized_roi)}</td>
                </tr>
              ))}
            </tbody>
            {/* The totals come from the payload, not from summing the rows, so the row cannot
              * disagree with the headline above it. The four cells with no total are empty on
              * purpose: quantity, average cost, price and ROI are not additive, and a dash or a
              * repeated figure there would invite the reader to add them up. */}
            <tfoot>
              <tr>
                <td>Total</td>
                <td />
                <td />
                <td />
                <td />
                <td data-testid="total-market-value">
                  {formatAmount(taxSummary.total_portfolio_value, currency)}
                </td>
                <td data-testid="total-realized">
                  {formatAmount(taxSummary.total_realized_pnl, currency)}
                </td>
                <td data-testid="total-unrealized">
                  {formatAmount(taxSummary.total_unrealized_pnl, currency)}
                </td>
                <td />
              </tr>
            </tfoot>
          </table>
          </div>

          <footer>
            <p data-testid="rounding-note">
              Figures are rounded for display from full-precision calculations.
            </p>
            <p data-testid="splits-note">
              Split-adjusted history is as recorded when this page was loaded; late-recorded
              splits can change past figures.
            </p>
          </footer>
        </>
      )}
    </section>
  );
}
