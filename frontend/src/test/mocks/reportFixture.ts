import type { TaxReport } from '../../types'

/**
 * Three payloads, shared by the component tests, the App tests and the MSW branch (the
 * unmatched one is read by the component test alone), so every surface describes a report
 * the server can actually emit — apart from one deliberate
 * exception, the totals-versus-rows disagreement described at the end of this comment,
 * which exists only to catch a renderer that adds rows up and is not a server payload:
 *
 * - `REPORT_FIXTURE` is the **realized-only** report. It carries an open position (20 of
 *   the 100 bought units are still held) but no `OPEN_LOT` row, because the selection did
 *   not ask for one. `market_value` / `unrealized_at_end` are `null` — the mark was not
 *   asked for — and the close provenance is null because no close was resolved. A fixture
 *   with marks and provenance beside this `kinds` echo would be a payload the server cannot
 *   produce, which is what allowed the default rendering to go untested.
 * - `REPORT_WITH_OPEN_LOTS_FIXTURE` is the same report after asking for `OPEN_LOT`: the
 *   mark, its provenance and the open-lot row are present.
 * - `REPORT_WITH_UNMATCHED_FIXTURE` is the realized-only report plus the tail of a second
 *   sell that no buy lot covers. It is the only payload with an `UNMATCHED` row, and it is
 *   shaped exactly as `ReportRow::unmatched` emits one (`schemas.rs:702-712`): the sell's
 *   identity and quantities, its computed money allocations null, and every buy-lot cell
 *   null because there is no lot to name.
 *
 * Totals that deliberately disagree with the rows: `lot_pnl` sums to 2400.00 while
 * `realized_in_window` says 1234.56. A renderer that adds rows up shows 2400.00 and the
 * test fails. The money is strings on purpose, exactly as the server sends it -- the report
 * is the one payload that is not normalized through `number` (types.ts), so a renderer that
 * tried to add these would concatenate them and be visible immediately.
 */
export const REPORT_FIXTURE: TaxReport = {
  context: {
    portfolio_id: 1, portfolio_name: 'Retirement', base_currency: 'USD', strategy: 'FIFO',
    threshold_days: 30, requested_from: '2024-01-01', requested_to: '2024-06-30',
    splits_note: 'Splits are as recorded.',
    // The realized selection: this fixture has one sold lot and no unmatched tail, which is
    // a report that asked for `UNMATCHED` and had none to show.
    kinds: ['SOLD_LOT', 'UNMATCHED'],
  },
  asset_totals: [{
    asset_id: 1, symbol: 'AAPL', asset_type: 'STOCK', asset_currency: 'USD',
    realized_in_window: '1234.56', realized_cumulative: '9999.99',
    // The position is open (20 units remain), but this selection asked for no mark and
    // resolved no close, so both are `null` -- not `"0"`, which would mean flat.
    unrealized_at_end: null, market_value: null, cost_basis: '2000.00',
    price_date_used: null, fx_rate_date_used: null, price_source: null,
    fx_applied: false, split_applied: false,
  }],
  totals: {
    realized_in_window: '1234.56', realized_cumulative: '9999.99',
    unrealized_at_end: null, market_value: null, cost_basis: '2000.00',
  },
  rows: [
    {
      row_type: 'SOLD_LOT', asset_id: 1, symbol: 'AAPL', asset_type: 'STOCK', asset_currency: 'USD',
      price_date_used: null, fx_rate_date_used: null, price_source: null,
      sell_transaction_id: 3, sell_date: '2024-05-01T00:00:00Z',
      sell_provenance_portfolio_id: 8, sell_provenance_portfolio_name: 'Sale Origin', sold_qty: '80.0',
      sell_price: '130.0', sell_fee: '0.0', proceeds: '10400.0', cost_basis: '8000.0',
      realized_pnl: '2400.0', matched_qty: '80.0', unmatched_qty: '0.0',
      buy_transaction_id: 1, buy_date: '2024-01-01T00:00:00Z',
      buy_provenance_portfolio_id: 7, buy_provenance_portfolio_name: 'Origin', buy_price: '100.0',
      unit_cost: '100.0', lot_matched_qty: '80.0', lot_qty_before_match: '100.0',
      lot_cost_basis: '8000.0', lot_proceeds: '10400.0', lot_pnl: '2400.0',
      holding_days: 121, term: null, original_qty: null, remaining_qty: null,
      market_value: null, unrealized_gain_loss: null, unrealized_roi: null,
    },
  ],
}

/**
 * The same report with `OPEN_LOT` asked for. Only this payload carries a mark, its close
 * provenance, and the open-lot row -- so it is the one the "show the end-of-window figures"
 * and "Price as of" assertions use.
 */
export const REPORT_WITH_OPEN_LOTS_FIXTURE: TaxReport = {
  ...REPORT_FIXTURE,
  context: {
    ...REPORT_FIXTURE.context,
    kinds: ['SOLD_LOT', 'OPEN_LOT', 'UNMATCHED'],
  },
  asset_totals: [{
    ...REPORT_FIXTURE.asset_totals[0],
    unrealized_at_end: '500.00', market_value: '2500.00',
    price_date_used: '2024-06-28', price_source: 'database',
  }],
  totals: {
    ...REPORT_FIXTURE.totals,
    unrealized_at_end: '500.00', market_value: '2500.00',
  },
  rows: [
    {
      ...REPORT_FIXTURE.rows[0],
      price_date_used: '2024-06-28', price_source: 'database',
    },
    {
      // 20 units bought at 100, marked at 125: 2000 of cost, 2500 of market value, 500
      // unrealized. The `OPEN_LOT` row carries the mark; no sell columns.
      row_type: 'OPEN_LOT', asset_id: 1, symbol: 'AAPL', asset_type: 'STOCK', asset_currency: 'USD',
      price_date_used: '2024-06-28', fx_rate_date_used: null, price_source: 'database',
      sell_transaction_id: null, sell_date: null,
      sell_provenance_portfolio_id: null, sell_provenance_portfolio_name: null,
      sold_qty: null, sell_price: null,
      sell_fee: null, proceeds: null, cost_basis: null, realized_pnl: null,
      matched_qty: null, unmatched_qty: null,
      buy_transaction_id: 1, buy_date: '2024-01-01T00:00:00Z',
      buy_provenance_portfolio_id: 7, buy_provenance_portfolio_name: 'Origin', buy_price: '100.0',
      unit_cost: '100.0', lot_matched_qty: null, lot_qty_before_match: null,
      lot_cost_basis: null, lot_proceeds: null, lot_pnl: null,
      holding_days: null, term: null, original_qty: '100.0', remaining_qty: '20.0',
      market_value: '2500.0', unrealized_gain_loss: '500.0', unrealized_roi: '0.25',
    },
  ],
}

/**
 * The realized-only report with a sell whose quantity no buy lot covers.
 *
 * A second sell (30 units, transaction 4) with `matched_qty: 0` and `unmatched_qty: 30`:
 * the shape `ReportRow::unmatched` produces for shares held before the ledger began. The
 * money allocations stay null rather than zero, because there is no matched quantity for
 * them to describe -- a zero would read as a realized figure of nothing.
 */
export const REPORT_WITH_UNMATCHED_FIXTURE: TaxReport = {
  ...REPORT_FIXTURE,
  rows: [
    REPORT_FIXTURE.rows[0],
    {
      row_type: 'UNMATCHED', asset_id: 1, symbol: 'AAPL', asset_type: 'STOCK', asset_currency: 'USD',
      price_date_used: null, fx_rate_date_used: null, price_source: null,
      sell_transaction_id: 4, sell_date: '2024-06-10T00:00:00Z',
      sell_provenance_portfolio_id: 8, sell_provenance_portfolio_name: 'Sale Origin', sold_qty: '30.0',
      sell_price: '140.0', sell_fee: '0.0', proceeds: null, cost_basis: null,
      realized_pnl: null, matched_qty: '0.0', unmatched_qty: '30.0',
      buy_transaction_id: null, buy_date: null,
      buy_provenance_portfolio_id: null, buy_provenance_portfolio_name: null,
      buy_price: null, unit_cost: null,
      lot_matched_qty: null, lot_qty_before_match: null, lot_cost_basis: null,
      lot_proceeds: null, lot_pnl: null, holding_days: null, term: null,
      original_qty: null, remaining_qty: null, market_value: null,
      unrealized_gain_loss: null, unrealized_roi: null,
    },
  ],
}
