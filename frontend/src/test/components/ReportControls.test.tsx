import { describe, it, expect, vi } from 'vitest'
import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import ReportControls, { TaxReportTable } from '../../components/ReportControls'
import { currentYearToDate, buildReportQuery, isoDate } from '../../utils/reportWindow'
import { REPORT_FIXTURE, REPORT_WITH_OPEN_LOTS_FIXTURE, REPORT_WITH_UNMATCHED_FIXTURE } from '../mocks/reportFixture'
import type { ReportErrorBody } from '../../types'

const window2024 = { from: '2024-01-01', to: '2024-06-30' }

const renderControls = (over: Partial<Record<string, unknown>> = {}) => render(
  <ReportControls
    window={window2024}
    onWindowChange={() => {}}
    includeOpenLots={false}
    onIncludeOpenLotsChange={() => {}}
    csvHref=""
    onRetry={() => {}}
    report={null}
    error={null}
    loading={false}
    today={new Date('2026-02-14T00:00:00Z')}
    {...over}
  />,
)

describe('currentYearToDate', () => {
  it('defaults to January 1 through today, not December 31', () => {
    // A default ending on December 31 is a future date for most of the year, and the route
    // rejects a future date with a 422 — so the default would be an error, not a default.
    const w = currentYearToDate(new Date('2026-02-14T00:00:00Z'))
    expect(w.from).toBe('2026-01-01')
    expect(w.to).toBe('2026-02-14')
  })
})

describe('ReportControls', () => {
  it('shows the window it was given and links the download at the same window', () => {
    render(
      <ReportControls
        window={window2024}
        onWindowChange={() => {}}
        includeOpenLots={false}
        onIncludeOpenLotsChange={() => {}}
        csvHref="/api/portfolios/1/tax-summary?from=2024-01-01&to=2024-06-30&strategy=FIFO&threshold_days=30&kinds=SOLD_LOT%2CUNMATCHED&format=csv"
        onRetry={() => {}}
        report={null}
        error={null}
        loading={false}
      />,
    )
    expect(screen.getByLabelText('From')).toHaveValue('2024-01-01')
    expect(screen.getByLabelText('To')).toHaveValue('2024-06-30')
    expect(screen.getByTestId('download-csv')).toHaveAttribute(
      'href',
      '/api/portfolios/1/tax-summary?from=2024-01-01&to=2024-06-30&strategy=FIFO&threshold_days=30&kinds=SOLD_LOT%2CUNMATCHED&format=csv',
    )
  })

  it('offers a quarter that has not happened yet as unavailable', async () => {
    const onWindowChange = vi.fn()
    render(
      <ReportControls
        window={{ from: '', to: '' }}
        onWindowChange={onWindowChange}
        includeOpenLots={false}
        onIncludeOpenLotsChange={() => {}}
        csvHref=""
        onRetry={() => {}}
        report={null}
        error={null}
        loading={false}
        today={new Date('2026-02-14T00:00:00Z')}
      />,
    )
    // Q1 has begun, Q3 has not. Q1's end is clamped to today: a future `to` is a 422
    // (backend_rust/src/api_routes/analytics.rs:669), so filling the full quarter would make
    // the button's only outcome an error. Q3 is disabled rather than filled with a window
    // that holds nothing, and a preset that silently clamped a future quarter's end would be
    // an invented date.
    await userEvent.click(screen.getByRole('button', { name: 'Q1' }))
    expect(onWindowChange).toHaveBeenCalledWith({ from: '2026-01-01', to: '2026-02-14' })
    expect(screen.getByRole('button', { name: 'Q3' })).toBeDisabled()
  })

  it('reports a 422 by naming the symbols and the count of what was omitted', () => {
    const error: ReportErrorBody = {
      error: 'no price or rate exists at or before the requested date',
      missing_prices: ['AAA', 'BBB'],
      missing_rates: [],
      missing_prices_total: 22,
      missing_rates_total: 0,
      retryable: false,
    }
    render(
      <ReportControls window={window2024} onWindowChange={() => {}} includeOpenLots={false}
        onIncludeOpenLotsChange={() => {}} csvHref="" onRetry={() => {}}
        report={null} error={error} loading={false} />,
    )
    expect(screen.getByTestId('report-error')).toHaveTextContent('AAA, BBB')
    expect(screen.getByTestId('report-error')).toHaveTextContent('20 more')
  })

  it('reports a capped rate list as capped, not as the whole list', () => {
    // The rate cap is 10 pairs and truncation has no flag of its own: `length < total` is the
    // only signal, and a capped list shown without its count reads as the complete one.
    const error: ReportErrorBody = {
      error: 'no price or rate exists at or before the requested date',
      missing_prices: [],
      missing_rates: [{ from: 'EUR', to: 'USD' }],
      missing_prices_total: 0,
      missing_rates_total: 4,
      retryable: false,
    }
    render(
      <ReportControls window={window2024} onWindowChange={() => {}} includeOpenLots={false}
        onIncludeOpenLotsChange={() => {}} csvHref="" onRetry={() => {}}
        report={null} error={error} loading={false} />,
    )
    expect(screen.getByTestId('report-error')).toHaveTextContent('EUR→USD')
    expect(screen.getByTestId('report-error')).toHaveTextContent('and 3 more')
  })

  it('does not claim omissions when the list is complete', () => {
    // The mirror of the two tests above: a complete list must not carry a count line.
    const error: ReportErrorBody = {
      error: 'no price or rate exists at or before the requested date',
      missing_prices: ['AAA'],
      missing_rates: [],
      missing_prices_total: 1,
      missing_rates_total: 0,
      retryable: false,
    }
    render(
      <ReportControls window={window2024} onWindowChange={() => {}} includeOpenLots={false}
        onIncludeOpenLotsChange={() => {}} csvHref="" onRetry={() => {}}
        report={null} error={error} loading={false} />,
    )
    expect(screen.getByTestId('report-error')).toHaveTextContent('AAA')
    expect(screen.getByTestId('report-error')).not.toHaveTextContent('more')
  })

  it('defaults to the realized kinds and asks for the open lots only when told to', async () => {
    // The tab is a tax report. An open lot is marked at a market close and is not a realized
    // gain, so it is opt-in -- and the control says so in its label, because a checkbox called
    // "open lots" beside a tax report otherwise reads like one more row to sum.
    const onIncludeOpenLotsChange = vi.fn()
    renderControls({ includeOpenLots: false, onIncludeOpenLotsChange })
    const toggle = screen.getByLabelText(/Show open lots/)
    expect(toggle).not.toBeChecked()
    await userEvent.click(toggle)
    expect(onIncludeOpenLotsChange).toHaveBeenCalledWith(true)
  })

  it('reflects the selection it was given and asks for the opposite on click', async () => {
    // The other direction. A control whose `checked` prop ignores `includeOpenLots` would
    // keep showing "unchecked" after the user turned the open lots on -- the control lying
    // about the selection it drives -- and a handler that always sent `ALL_KINDS` would
    // leave the open lots in the fetch after the box was cleared.
    const onIncludeOpenLotsChange = vi.fn()
    renderControls({ includeOpenLots: true, onIncludeOpenLotsChange })
    const toggle = screen.getByLabelText(/Show open lots/)
    expect(toggle).toBeChecked()
    await userEvent.click(toggle)
    expect(onIncludeOpenLotsChange).toHaveBeenCalledWith(false)
  })

  it('offers no download without a window, because `format=csv` alone is a 422', () => {
    render(
      <ReportControls window={{ from: '', to: '' }} onWindowChange={() => {}} includeOpenLots={false}
        onIncludeOpenLotsChange={() => {}} csvHref=""
        onRetry={() => {}} report={null} error={null} loading={false} />,
    )
    expect(screen.queryByTestId('download-csv')).toBeNull()
  })

  it('offers a retry when the deadline trips', async () => {
    const onRetry = vi.fn()
    const error: ReportErrorBody = {
      error: 'the report exceeded its 20 second deadline',
      missing_prices: [], missing_rates: [], missing_prices_total: 0, missing_rates_total: 0,
      retryable: true,
    }
    render(
      <ReportControls window={window2024} onWindowChange={() => {}} includeOpenLots={false}
        onIncludeOpenLotsChange={() => {}} csvHref="" onRetry={onRetry}
        report={null} error={error} loading={false} />,
    )
    expect(screen.getByTestId('report-error')).toHaveTextContent('the report exceeded its 20 second deadline')
    await userEvent.click(screen.getByRole('button', { name: /try again/i }))
    expect(onRetry).toHaveBeenCalled()
  })
})

describe('TaxReportTable', () => {
  /**
   * The cell under a named column header, resolved by header text rather than by position.
   *
   * The rule the browser smoke already follows (`e2e/sell-pnl.smoke.mjs:126-128`): a
   * hardcoded cell index silently reads the wrong column the moment anyone inserts one, and
   * the failure then names a date while showing a quantity -- which points nowhere near the
   * insertion that caused it.
   */
  const cellUnder = (row: HTMLElement, header: string) => {
    const headers = screen.getAllByRole('columnheader').map((th) => th.textContent?.trim())
    const index = headers.indexOf(header)
    expect(index, `no "${header}" column among ${JSON.stringify(headers)}`).toBeGreaterThanOrEqual(0)
    return within(row).getAllByRole('cell')[index]
  }


  it('prints the payload totals and never a sum of the rows', () => {
    // Review Focus 2. The rows' `lot_pnl` sums to 2400.00 and the payload's total is
    // 1234.56; the screen must show the server's figure.
    render(<TaxReportTable report={REPORT_FIXTURE} />)
    expect(screen.getByTestId('total-realized-in-window')).toHaveTextContent('$1,234.56')
    expect(screen.getByTestId('total-realized-in-window')).not.toHaveTextContent('2,400.00')
  })

  it('says widening the window past a sale can produce a missing price', () => {
    // Two different 422s reach the same panel. When the response listed missing symbols or
    // pairs, the price or rate is not there and the strategy cannot conjure it. A missing
    // *price* is the one exception the window can fix: widen it past the sale and the
    // position is flat, and a flat position needs no close. The copy says so -- but only
    // for prices, because a wider window never supplies a missing pair rate.
    renderControls({
      error: {
        error: 'no price or rate exists at or before the requested date',
        missing_prices: ['ZZZZ'], missing_rates: [],
        missing_prices_total: 1, missing_rates_total: 0, retryable: false,
      },
    })
    expect(screen.getByText(/no price or rate for what is listed/i)).toBeInTheDocument()
    expect(screen.getByText(/changing the strategy will not produce it/i)).toBeInTheDocument()
    expect(screen.getByText(/widening the window past a sale can/i)).toBeInTheDocument()
    expect(screen.queryByText(/changing the dates or the strategy/i)).toBeNull()
    expect(screen.queryByText(/the dates or the strategy have to change/i)).toBeNull()
  })

  it('offers the widening sentence for a missing price only, never for a missing rate', () => {
    // A wider window answers nothing about a missing pair rate: the rate lookup runs at the
    // transaction dates regardless of the window, so offering the widening sentence here
    // would send the user fiddling with a control that cannot help.
    renderControls({
      error: {
        error: 'no price or rate exists at or before the requested date',
        missing_prices: [], missing_rates: [{ from: 'USD', to: 'EUR' }],
        missing_prices_total: 0, missing_rates_total: 1, retryable: false,
      },
    })
    expect(screen.getByText(/changing the strategy will not produce it\./i)).toBeInTheDocument()
    expect(screen.queryByText(/widening the window past a sale can/i)).toBeNull()
  })

  it('does blame the window when nothing was listed', () => {
    renderControls({
      error: {
        error: '`to` is in the future', missing_prices: [], missing_rates: [],
        missing_prices_total: 0, missing_rates_total: 0, retryable: false,
      },
    })
    expect(screen.getByText(/the dates or the strategy have to change/i)).toBeInTheDocument()
  })

  it('hides the end-of-window figures and the close column when the payload carries no open lots', () => {
    // A realized-only report that still displayed "Unrealized at end" would invite the same
    // reading the row selection exists to prevent: unrealized P&L is not in the window and is
    // not reportable. The figures are still in the payload and in the CSV's `asset_*`
    // columns; this is visibility, and it is decided by the server's own `context.kinds` echo
    // rather than by counting rows. The same rule hides "Price as of": no close was resolved,
    // so every cell would be an em dash under a heading that promises provenance.
    render(<TaxReportTable report={REPORT_FIXTURE} />)
    expect(screen.getByTestId('total-realized-in-window')).toBeInTheDocument()
    expect(screen.queryByTestId('total-unrealized-at-end')).toBeNull()
    expect(screen.queryByTestId('total-market-value')).toBeNull()
    expect(screen.queryByTestId('total-cost-basis')).toBeNull()
    expect(screen.queryByRole('columnheader', { name: 'Price as of' })).toBeNull()
    expect(screen.queryByTestId('row-0-price-date')).toBeNull()
  })

  it('shows them again when the open lots were asked for', () => {
    // The payload here is the marked one, because a realized-only payload cannot carry these
    // figures: the server nulls them unless `OPEN_LOT` was selected.
    render(<TaxReportTable report={REPORT_WITH_OPEN_LOTS_FIXTURE} />)
    expect(screen.getByTestId('total-unrealized-at-end')).toHaveTextContent('$500.00')
    expect(screen.getByTestId('total-market-value')).toHaveTextContent('$2,500.00')
    expect(screen.getByTestId('total-cost-basis')).toHaveTextContent('$2,000.00')
    expect(screen.getByRole('columnheader', { name: 'Price as of' })).toBeInTheDocument()
    expect(screen.getByTestId('row-0-price-date')).toHaveTextContent('2024-06-28')
  })

  it('names the window that was actually applied and the close it used', () => {
    render(<TaxReportTable report={REPORT_WITH_OPEN_LOTS_FIXTURE} />)
    expect(screen.getByTestId('report-context')).toHaveTextContent('2024-01-01')
    expect(screen.getByTestId('report-context')).toHaveTextContent('2024-06-30')
    expect(screen.getByTestId('row-0-price-date')).toHaveTextContent('2024-06-28')
  })

  it('holds a crypto money column to one scale so the column lines up', () => {
    // Why the scale comes from the rows rather than a constant: a fixed 2 dp renders
    // `0.0012` BTC as `₿ 0.00` -- a holding shown as no holding -- and a fixed 8 pads
    // `10400.0` into `10400.00000000`. One row here needs four decimals, so the column moves
    // to four and both rows line up on the right edge; the quantity column does the same at
    // its own, much coarser, scale.
    const lot = (over: object) => ({ ...REPORT_FIXTURE.rows[0], ...over })
    render(
      <TaxReportTable
        report={{
          ...REPORT_FIXTURE,
          context: { ...REPORT_FIXTURE.context, base_currency: 'BTC' },
          rows: [
            lot({ lot_matched_qty: '0.5', lot_proceeds: '0.5012', lot_pnl: '0.0034' }),
            lot({ lot_matched_qty: '80', lot_proceeds: '10400.0', lot_pnl: '2400.0' }),
          ],
        } as typeof REPORT_FIXTURE}
      />,
    )
    const first = screen.getAllByRole('row')[1]
    const second = screen.getAllByRole('row')[2]
    expect(cellUnder(first, 'Value')).toHaveTextContent('₿ 0.5012')
    expect(cellUnder(second, 'Value')).toHaveTextContent('₿ 10,400.0000')
    expect(cellUnder(first, 'Gain/Loss')).toHaveTextContent('₿ 0.0034')
    expect(cellUnder(second, 'Gain/Loss')).toHaveTextContent('₿ 2,400.0000')
    expect(cellUnder(first, 'Quantity')).toHaveTextContent('0.5')
    expect(cellUnder(second, 'Quantity')).toHaveTextContent('80.0')
  })

  it('leaves an ISO money column at its minor units however the rows are written', () => {
    // The other half of the rule: a USD column is not allowed to widen, because the screen
    // quantises and the CSV carries the exact figure (`types.ts`). The engine does not round,
    // so a four-decimal USD figure is ordinary payload, and it must still print as money.
    const lot = (over: object) => ({ ...REPORT_FIXTURE.rows[0], ...over })
    render(
      <TaxReportTable
        report={{
          ...REPORT_FIXTURE,
          rows: [
            lot({ lot_proceeds: '10400.0049', lot_pnl: '2400.0012' }),
            lot({ lot_proceeds: '10400.0', lot_pnl: '2400.0' }),
          ],
        } as typeof REPORT_FIXTURE}
      />,
    )
    const first = screen.getAllByRole('row')[1]
    expect(cellUnder(first, 'Value')).toHaveTextContent('$10,400.00')
    expect(cellUnder(first, 'Gain/Loss')).toHaveTextContent('$2,400.00')
  })

  it('keeps a nine-decimal report quantity exact instead of rounding it to zero', () => {
    const lot = (over: object) => ({ ...REPORT_FIXTURE.rows[0], ...over })
    render(
      <TaxReportTable
        report={{
          ...REPORT_FIXTURE,
          rows: [lot({ lot_matched_qty: '0.000000001' })],
        } as typeof REPORT_FIXTURE}
      />,
    )
    const row = screen.getAllByRole('row')[1]
    expect(cellUnder(row, 'Quantity')).toHaveTextContent('0.000000001')
  })

  it('keeps twelve-decimal crypto money strings exact in the report table', () => {
    const lot = (over: object) => ({ ...REPORT_FIXTURE.rows[0], ...over })
    render(
      <TaxReportTable
        report={{
          ...REPORT_FIXTURE,
          context: { ...REPORT_FIXTURE.context, base_currency: 'ETH' },
          rows: [lot({
            lot_proceeds: '123456.123456789012',
            lot_pnl: '0.000000000001',
          })],
        } as typeof REPORT_FIXTURE}
      />,
    )
    const row = screen.getAllByRole('row')[1]
    expect(cellUnder(row, 'Value')).toHaveTextContent('Ξ 123,456.123456789012')
    expect(cellUnder(row, 'Gain/Loss')).toHaveTextContent('Ξ 0.000000000001')
  })

  it('shows the lot purchase date beside the sale date, without a time part', () => {
    render(<TaxReportTable report={REPORT_FIXTURE} />)
    expect(screen.getByRole('columnheader', { name: 'Sell Date' })).toBeInTheDocument()
    expect(screen.getByRole('columnheader', { name: 'Buy Date' })).toBeInTheDocument()
    const soldLotRow = screen.getAllByRole('row')[1]
    expect(cellUnder(soldLotRow, 'Sell Date')).toHaveTextContent('2024-05-01')
    expect(cellUnder(soldLotRow, 'Buy Date')).toHaveTextContent('2024-01-01')
    expect(soldLotRow).not.toHaveTextContent('T00:00:00Z')
  })

  it('leaves the sale date empty on an open lot and keeps its buy date date-only', () => {
    render(<TaxReportTable report={REPORT_WITH_OPEN_LOTS_FIXTURE} />)
    const openLotRow = screen.getAllByRole('row')[2]
    expect(cellUnder(openLotRow, 'Sell Date')).toHaveTextContent('—')
    expect(cellUnder(openLotRow, 'Buy Date')).toHaveTextContent('2024-01-01')
    expect(openLotRow).not.toHaveTextContent('T00:00:00Z')
  })

  it('shows an unmatched row\'s sale date and an em dash where its buy date would be', () => {
    // The row that most needs the empty buy date: quantity left the portfolio and no lot
    // covers it, so there is no purchase to name. A blank cell would read as data the
    // renderer failed to fill; the em dash is the payload's own null, and it is what says
    // the absence is the fact rather than a gap. Same rule as the money cells beside it.
    render(<TaxReportTable report={REPORT_WITH_UNMATCHED_FIXTURE} />)
    const unmatchedRow = screen.getAllByRole('row')[2]
    expect(within(unmatchedRow).getByText('UNMATCHED')).toBeInTheDocument()
    expect(cellUnder(unmatchedRow, 'Sell Date')).toHaveTextContent('2024-06-10')
    expect(cellUnder(unmatchedRow, 'Buy Date')).toHaveTextContent('—')
    expect(cellUnder(unmatchedRow, 'Value')).toHaveTextContent('—')
    expect(cellUnder(unmatchedRow, 'Gain/Loss')).toHaveTextContent('—')
    expect(unmatchedRow).not.toHaveTextContent('T00:00:00Z')
  })

  it('shows buy and sell provenance and an em dash for an absent buy side', () => {
    render(<TaxReportTable report={REPORT_WITH_UNMATCHED_FIXTURE} />)
    const soldLotRow = screen.getAllByRole('row')[1]
    const unmatchedRow = screen.getAllByRole('row')[2]
    expect(cellUnder(soldLotRow, 'Sell portfolio')).toHaveTextContent('Sale Origin (#8)')
    expect(cellUnder(soldLotRow, 'Buy portfolio')).toHaveTextContent('Origin (#7)')
    expect(cellUnder(unmatchedRow, 'Sell portfolio')).toHaveTextContent('Sale Origin (#8)')
    expect(cellUnder(unmatchedRow, 'Buy portfolio')).toHaveTextContent('—')
  })

  it('right-aligns the figure columns and keeps the labels on the left edge', () => {
    // A column of money is read by comparing digits, which needs the right edge; a label is
    // read by its first character, which needs the left one. Marked per column rather than
    // by position because this table's column set is not fixed -- "Price as of" appears and
    // disappears with the row selection, and a positional rule would shift with it.
    render(<TaxReportTable report={REPORT_WITH_OPEN_LOTS_FIXTURE} />)
    expect(
      screen.getAllByRole('columnheader').map((th) => `${th.textContent}=${th.classList.contains('num') ? 'right' : 'left'}`),
    ).toEqual([
      'Symbol=left', 'Kind=left', 'Sell Date=left', 'Buy Date=left',
      'Sell portfolio=left', 'Buy portfolio=left',
      'Quantity=right', 'Value=right', 'Gain/Loss=right', 'Price as of=left',
    ])
    // And the body cells line up under their headings, including the em dashes that stand
    // where a figure would be -- an unaligned dash in a right-aligned column is the tell that
    // the cell was missed.
    const soldLotRow = screen.getAllByRole('row')[1]
    expect(within(soldLotRow).getAllByRole('cell').map((td) => td.classList.contains('num')))
      .toEqual([false, false, false, false, false, false, true, true, true, false])
  })
})

describe('the client clock must agree with the server\'s', () => {
  // The route rejects a `to` after `Utc::now().date_naive()` (analytics.rs:71, :669). Building
  // the client's "today" from LOCAL parts made the default window a future date for every user
  // east of UTC during the first hours of their day, so the tab 422'd on open.
  //
  // *** Read this test's limitation. *** `test/setup.ts` pins TZ=UTC, where local and UTC parts
  // are identical, so this cannot fail on the suite's own clock. It pins the definition -- the
  // value must equal the UTC date -- and would catch a revert to local parts on any host that is
  // not UTC. The fix itself is verified by the server reading UTC, not by this test.
  it('derives the date from UTC parts, not the local calendar', () => {
    // The route rejects a `to` after `Utc::now().date_naive()` (analytics.rs:71, :669). Built
    // from local parts, the default window was a future date for every user east of UTC during
    // the first hours of their day, so the tab 422'd on open and no preset could rescue it.
    //
    // `test/setup.ts` pins TZ=UTC, where local and UTC parts are identical, so the suite's own
    // clock cannot see the difference. Overriding TZ for this one test makes them differ: at
    // UTC+14, noon UTC is already the next local day. Verified to fail when isoDate is reverted
    // to local parts.
    const previous = process.env.TZ
    process.env.TZ = 'Pacific/Kiritimati'
    try {
      const d = new Date('2026-02-14T12:00:00Z')
      expect(d.getDate()).toBe(15)          // the local calendar, which the route would refuse
      expect(isoDate(d)).toBe('2026-02-14') // what the server calls today
    } finally {
      process.env.TZ = previous
    }
  })
})

describe('buildReportQuery', () => {
  it('omits a window side that is empty instead of sending an empty parameter', () => {
    // `from=` is not a date: the route answers 422 "from: expected YYYY-MM-DD". A single-sided
    // window is legal (the server defaults the other side to inception / today), so the empty
    // side must be absent, not blank.
    expect(buildReportQuery(1, { from: '', to: '2024-06-30' }, 'FIFO', 30, ['SOLD_LOT', 'UNMATCHED'])).toContain('to=2024-06-30')
    expect(buildReportQuery(1, { from: '', to: '2024-06-30' }, 'FIFO', 30, ['SOLD_LOT', 'UNMATCHED'])).not.toContain('from=')
    expect(buildReportQuery(1, { from: '2024-01-01', to: '' }, 'FIFO', 30, ['SOLD_LOT', 'UNMATCHED'])).not.toContain('to=')
  })

  it('always sends the row kinds, comma-separated', () => {
    // Always, even when it equals the server's default: an absent parameter and an explicit
    // realized selection produce the same rows but cannot be told apart, and the selection is
    // what makes an `OPEN_LOT`-less report readable.
    const url = new URL(
      `http://x${buildReportQuery(1, window2024, 'FIFO', 30, ['SOLD_LOT', 'UNMATCHED'])}`,
    )
    expect(url.searchParams.get('kinds')).toBe('SOLD_LOT,UNMATCHED')
    const withOpen = new URL(
      `http://x${buildReportQuery(1, window2024, 'FIFO', 30, ['SOLD_LOT', 'OPEN_LOT', 'UNMATCHED'])}`,
    )
    expect(withOpen.searchParams.get('kinds')).toBe('SOLD_LOT,OPEN_LOT,UNMATCHED')
  })
})

describe('ReportControls guards', () => {
  const render2 = (over: Record<string, unknown> = {}) => render(
    <ReportControls
      window={window2024}
      onWindowChange={() => {}}
      includeOpenLots={false}
      onIncludeOpenLotsChange={() => {}}
      csvHref="/api/x"
      onRetry={() => {}}
      report={null}
      error={null}
      loading={false}
      today={new Date('2026-02-14T00:00:00Z')}
      {...over}
    />,
  )

  it('caps both date inputs at the server-side today', () => {
    // The preset clamp is half the rule; a typed future date is the half a user actually hits.
    render2()
    expect(screen.getByLabelText('To')).toHaveAttribute('max', '2026-02-14')
    expect(screen.getByLabelText('From')).toHaveAttribute('max', '2026-02-14')
  })

  it('says inception when the window had no lower bound', () => {
    // The fixture always has a requested_from, so this branch was unexercised: `?? ''` passed.
    render(<TaxReportTable report={{ ...REPORT_FIXTURE, context: { ...REPORT_FIXTURE.context, requested_from: null } }} />)
    expect(screen.getByTestId('report-context')).toHaveTextContent('inception')
  })
})
