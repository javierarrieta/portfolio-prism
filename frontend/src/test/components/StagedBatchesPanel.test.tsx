import { render, screen, waitFor, within, fireEvent } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import StagedBatchesPanel from '../../components/StagedBatchesPanel'

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'Content-Type': 'application/json' },
  })
}

const HANDLE = 'a'.repeat(64)

/** A batch waiting for a decision. `expires_at` is a day in the future so the local clock
 * would call it live; the `expired` flag is what the panel must read instead. */
const STAGED = {
  handle: HANDLE,
  status: 'staged',
  created_at: '2026-11-18T10:00:00Z',
  expires_at: new Date(Date.now() + 86_400_000).toISOString(),
  approved_at: null,
  applied_at: null,
  asset_count: 1,
  transaction_count: 3,
  expired: false,
}

/** The impossible row: `expires_at` in the future and `expired` true. No database can
 * produce it, which is the point — the only way this renders as expired is if the panel
 * reads the server's verdict rather than comparing a timestamp to `Date.now()`. */
const SERVER_SAYS_EXPIRED = { ...STAGED, expired: true }

/**
 * The shape `render_preview` writes (`backend_rust/src/agent/staging.rs`), plus a field this
 * component has never heard of. The old fixture invented its own shape — `{New: {...}}` for the
 * target and an array of rows under `transactions` — which is why the panel could be rewritten
 * around a table and no test noticed the two had never agreed.
 */
const PREVIEW = {
  target: { kind: 'new', name: 'Depot', base_currency: 'EUR' },
  assets: [
    {
      symbol: 'IWDA',
      name: 'iShares Core MSCI World',
      isin: 'IE00B4L5Y983',
      asset_type: 'ETF',
      currency: null,
      currency_assumed: true,
      transactions: 3,
      money: { quantity_min: '1.5', quantity_max: '4.0', price_min: '82.34', price_max: '91.00', fee_max: '1.20' },
      first_date: '2024-03-01',
      last_date: '2024-06-11',
    },
  ],
  totals: {
    assets: 1,
    transactions: 3,
    money: { quantity_min: '1.5', quantity_max: '4.0', price_min: '82.34', price_max: '91.00', fee_max: '1.20' },
  },
  warnings: [
    'one or more assets carry no currency and will take the portfolio\'s base currency',
  ],
  a_field_the_panel_does_not_know: 'still shown',
  status: 'staged',
  expires_at: STAGED.expires_at,
  expired: false,
}

let fetchMock: ReturnType<typeof vi.fn>
let approveStatus = 200
let approveBody: Record<string, unknown> = { status: 'approved' }

beforeEach(() => {
  approveStatus = 200
  approveBody = { status: 'approved' }
  fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = String(input)
    const method = String(init?.method ?? 'GET')
    if (url.endsWith('/staged-batches') && method === 'GET') {
      return jsonResponse([STAGED])
    }
    if (url.includes('/approve') && method === 'POST') {
      return jsonResponse(approveBody, approveStatus)
    }
    if (url.includes('/staged-batches/') && method === 'GET') {
      return jsonResponse(PREVIEW)
    }
    throw new Error(`unexpected request: ${method} ${url}`)
  })
  vi.stubGlobal('fetch', fetchMock)
})

afterEach(() => {
  vi.unstubAllGlobals()
})

describe('StagedBatchesPanel', () => {
  it('shows the server verdict on expiry, not the browser clock', async () => {
    // The row is impossible locally: a future `expires_at` with `expired: true`. If the
    // panel ever derives liveness from `Date.now()` — impure, and a second authority
    // disagreeing with the one that enforces expiry — this is the test that fails.
    fetchMock.mockImplementation(async (input: RequestInfo | URL) => {
      const url = String(input)
      if (url.endsWith('/staged-batches')) return jsonResponse([SERVER_SAYS_EXPIRED])
      // The detail carries the same verdict, exactly as the route computes it: both the
      // list and the detail answer `expired`, and a test that let them disagree would be
      // testing a state the server cannot produce.
      return jsonResponse({ ...PREVIEW, expired: true })
    })

    render(<StagedBatchesPanel />)
    const row = await screen.findByTestId(`staged-row-${HANDLE}`)
    expect(row.textContent).toContain('expired')

    // And the offer to approve is withdrawn, because offering it invites a refusal.
    fireEvent.click(row.querySelector('button')!)
    await waitFor(() => expect(screen.getByTestId('staged-detail')).toBeTruthy())
    expect(screen.queryByTestId('staged-approve')).toBeNull()
  })

  it('renders the proposal as a table a human can actually read', async () => {
    render(<StagedBatchesPanel />)
    const row = await screen.findByTestId(`staged-row-${HANDLE}`)
    fireEvent.click(row.querySelector('button')!)

    // The summary line: what the batch writes into, and the extremes across every asset.
    const summary = await screen.findByTestId('staged-summary')
    expect(summary.textContent).toContain('Depot')
    expect(summary.textContent).toContain('EUR')
    expect(summary.textContent).toContain('1 asset')
    expect(summary.textContent).toContain('3 transactions')
    expect(summary.textContent).toContain('82.34 – 91.00')

    const asset = await screen.findByTestId('staged-asset-0')
    // Cell by cell, because `asset.textContent` contains '3' no matter what the Rows column
    // says — '82.34' has one. A column that renders '—' must be able to fail its own test.
    const cells = within(asset).getAllByRole('cell')
    // Asset and ISIN: the identity the approval rests on. Both were in the JSON the panel
    // replaced, and a symbol alone cannot tell IWDA from the next thing that trades as it.
    expect(cells[0].textContent).toContain('IWDA')
    expect(cells[0].textContent).toContain('iShares Core MSCI World')
    expect(cells[1].textContent).toBe('IE00B4L5Y983')
    expect(cells[2].textContent).toBe('ETF')
    // The payload carried no currency. "—" would be a second lie: the row is not currency-less,
    // it silently takes the portfolio's base currency at apply time. So `assumed` replaces the
    // dash, in the Currency column, rather than trailing a dash that is still there.
    expect(cells[3].textContent).toBe('assumed')
    expect(cells[4].textContent).toBe('3')
    expect(cells[5].textContent).toBe('82.34 – 91.00')
    // The payload sent '1.5' and '4.0'; the column shows '1.50 – 4.00'. Padded, not rounded
    // -- see the test below for the case padding must not touch.
    expect(cells[6].textContent).toBe('1.50 – 4.00')
    expect(cells[7].textContent).toBe('1.20')
    expect(cells[8].textContent).toBe('2024-03-01 / 2024-06-11')

    // And what `assumed` means, in prose a touch user and a screen reader both reach.
    const legend = await screen.findByTestId('staging-legend')
    expect(legend.textContent).toContain("takes the portfolio's base currency")

    const warnings = await screen.findByTestId('staged-warnings')
    expect(warnings.textContent).toContain('will take the portfolio')
  })

  it('names a field the backend added once, not once per asset', async () => {
    // A new field arrives on every asset, so a per-asset list would print it 25 times and bury
    // the one name the reader needs. Dedupe is the whole point of this test.
    fetchMock.mockImplementation(async (input: RequestInfo | URL) => {
      const url = String(input)
      if (url.endsWith('/staged-batches')) return jsonResponse([STAGED])
      return jsonResponse({
        ...PREVIEW,
        assets: [1, 2, 3].map((n) => ({ ...PREVIEW.assets[0], symbol: `S${n}`, newfield: n })),
      })
    })
    render(<StagedBatchesPanel />)
    const row = await screen.findByTestId(`staged-row-${HANDLE}`)
    fireEvent.click(row.querySelector('button')!)

    const unknown = await screen.findByTestId('staged-unknown')
    expect((unknown.textContent?.match(/newfield/g) ?? []).length).toBe(1)
    expect(unknown.textContent).toContain('a_field_the_panel_does_not_know')
  })

  it('says so when `assets` is not the array the table reads', async () => {
    // The failure this guards is silence: `objects()` yields no rows for a shape it does not
    // understand, and an empty table under a "1 asset" summary is how a row goes missing from
    // an approval without anything on screen admitting it.
    fetchMock.mockImplementation(async (input: RequestInfo | URL) => {
      const url = String(input)
      if (url.endsWith('/staged-batches')) return jsonResponse([STAGED])
      return jsonResponse({ ...PREVIEW, assets: { oops: true } })
    })
    render(<StagedBatchesPanel />)
    const row = await screen.findByTestId(`staged-row-${HANDLE}`)
    fireEvent.click(row.querySelector('button')!)

    expect(screen.queryAllByTestId(/^staged-asset-/)).toHaveLength(0)
    const unknown = await screen.findByTestId('staged-unknown')
    expect(unknown.textContent).toContain('1 asset entry is stored in a shape this table cannot read')
  })

  it('names the stored fields it does not render, instead of dropping them', async () => {
    render(<StagedBatchesPanel />)
    const row = await screen.findByTestId(`staged-row-${HANDLE}`)
    fireEvent.click(row.querySelector('button')!)

    // A `<pre>` of the whole document could not hide anything; a table can, silently, the
    // moment the backend grows a field. This is the price of the table and it is paid here.
    const unknown = await screen.findByTestId('staged-unknown')
    expect(unknown.textContent).toContain('a_field_the_panel_does_not_know')
  })

  it('renders the stored preview verbatim, including what it does not understand', async () => {
    render(<StagedBatchesPanel />)
    const row = await screen.findByTestId(`staged-row-${HANDLE}`)
    fireEvent.click(row.querySelector('button')!)

    const pre = await screen.findByTestId('staged-preview')
    // The bytes are behind a disclosure now, so prove a human can actually reach them: hidden
    // content in the DOM is not content a reader saw, and this panel is the approval.
    expect(pre).not.toBeVisible()
    await userEvent.click(screen.getByText('Show the exact stored payload'))
    expect(pre).toBeVisible()
    // A field the component has never seen still appears, which is only true if the panel
    // prints the server's document rather than re-projecting it into a shape of its own.
    // Re-projecting is how a human ends up approving a rendering instead of a proposal.
    expect(pre.textContent).toContain('a_field_the_panel_does_not_know')
    expect(pre.textContent).toContain('still shown')
    expect(pre.textContent).toContain('82.34')
  })

  it('explains a refused approval with the state the server found', async () => {
    approveStatus = 409
    approveBody = { error: 'not_approvable', current_status: 'approved' }
    vi.stubGlobal('confirm', () => true)

    render(<StagedBatchesPanel />)
    const row = await screen.findByTestId(`staged-row-${HANDLE}`)
    fireEvent.click(row.querySelector('button')!)
    await waitFor(() => expect(screen.getByTestId('staged-detail')).toBeTruthy())

    fireEvent.click(screen.getByTestId('staged-approve'))
    const notice = await screen.findByTestId('staged-notice')
    // "already approved" and "gone" are different problems; the panel says which.
    expect(notice.textContent).toContain('approved')
    expect(notice.textContent).toContain('Someone else acted on it first')
  })

  it('says so when nothing is waiting', async () => {
    fetchMock.mockImplementation(async () => jsonResponse([]))
    render(<StagedBatchesPanel />)
    expect(await screen.findByTestId('staged-empty')).toBeTruthy()
  })

  it('repeats the server\'s reason when a 409 gives one', async () => {
    // An expired batch is still `staged`, so the panel's own sentence — "someone else acted on
    // it first" — would invent a second party. The server knows it was the clock, and its
    // `detail` wins wherever it sends one.
    approveStatus = 409
    approveBody = {
      error: 'not_approvable',
      current_status: 'staged',
      expired: true,
      detail: 'this batch has expired; it can no longer be approved or applied',
    }
    vi.stubGlobal('confirm', () => true)

    render(<StagedBatchesPanel />)
    const row = await screen.findByTestId(`staged-row-${HANDLE}`)
    fireEvent.click(row.querySelector('button')!)
    await waitFor(() => expect(screen.getByTestId('staged-detail')).toBeTruthy())

    fireEvent.click(screen.getByTestId('staged-approve'))
    const notice = await screen.findByTestId('staged-notice')
    expect(notice.textContent).toContain('expired')
    expect(notice.textContent).not.toContain('Someone else acted on it first')
  })

  it('pads the payload decimals to two digits and never rounds one that carries more', async () => {
    // This preview shows the broker's own strings, and what is on screen is what the batch
    // will store. So a ragged column can only be padded, never rounded: `82.3456` keeps all
    // four digits, `4.000` keeps its own trailing precision, and a value the helper cannot
    // parse is shown exactly as it arrived rather than turned into a dash.
    fetchMock.mockImplementation(async (input: RequestInfo | URL) => {
      const url = String(input)
      if (url.endsWith('/staged-batches')) return jsonResponse([STAGED])
      if (url.includes('/staged-batches/')) {
        return jsonResponse({
          ...PREVIEW,
          assets: [{
            ...PREVIEW.assets[0],
            money: {
              quantity_min: '1', quantity_max: '4.000',
              price_min: '82.3456', price_max: '91', fee_max: 'n/a',
            },
          }],
        })
      }
      return jsonResponse({})
    })
    render(<StagedBatchesPanel />)
    const row = await screen.findByTestId(`staged-row-${HANDLE}`)
    fireEvent.click(row.querySelector('button')!)
    const asset = await screen.findByTestId('staged-asset-0')
    const cells = within(asset).getAllByRole('cell')
    expect(cells[5].textContent).toBe('82.3456 – 91.00')
    expect(cells[6].textContent).toBe('1.00 – 4.000')
    expect(cells[7].textContent).toBe('n/a')
  })

  it('pads max fee in both the summary line and the asset table', async () => {
    const money = {
      quantity_min: '1.5', quantity_max: '4.0',
      price_min: '82.34', price_max: '91.00', fee_max: '1.5',
    }
    fetchMock.mockImplementation(async (input: RequestInfo | URL) => {
      const url = String(input)
      if (url.endsWith('/staged-batches')) return jsonResponse([STAGED])
      if (url.includes('/staged-batches/')) {
        return jsonResponse({
          ...PREVIEW,
          assets: [{ ...PREVIEW.assets[0], money }],
          totals: { ...PREVIEW.totals, money },
        })
      }
      return jsonResponse({})
    })
    render(<StagedBatchesPanel />)
    const row = await screen.findByTestId(`staged-row-${HANDLE}`)
    fireEvent.click(row.querySelector('button')!)
    const summary = await screen.findByTestId('staged-summary')
    expect(summary.textContent).toContain('max fee 1.50')
    const asset = await screen.findByTestId('staged-asset-0')
    expect(within(asset).getAllByRole('cell')[7].textContent).toBe('1.50')
  })

  it('right-aligns the counts and the money ranges, and leaves the text alone', async () => {
    // The queue table and the per-asset table both carry figures a reviewer scans downward
    // before approving a batch: counts, the price and quantity ranges, the fee ceiling. The
    // timestamps, status and identifiers stay on the left edge -- they are read by eye for
    // their first characters, not compared digit by digit.
    render(<StagedBatchesPanel />)
    const row = await screen.findByTestId(`staged-row-${HANDLE}`)
    const map = () => screen.getAllByRole('columnheader')
      .map((th) => `${th.textContent}=${th.classList.contains('num') ? 'right' : 'left'}`)
    expect(map()).toEqual([
      'Staged=left', 'Status=left', 'Assets=right', 'Rows=right', 'Expires=left', '=left',
    ])
    expect(within(row).getAllByRole('cell').map((td) => td.classList.contains('num')))
      .toEqual([false, false, true, true, false, false])

    fireEvent.click(row.querySelector('button')!)
    await waitFor(() => expect(screen.getByTestId('staged-assets')).toBeTruthy())
    expect(map().slice(6)).toEqual([
      'Asset=left', 'ISIN=left', 'Type=left', 'Currency=left', 'Rows=right', 'Price=right',
      'Quantity=right', 'Max fee=right', 'First / last=left',
    ])
    const assetRow = screen.getByTestId('staged-asset-0')
    expect(within(assetRow).getAllByRole('cell').map((td) => td.classList.contains('num')))
      .toEqual([false, false, false, false, true, true, true, true, false])
  })
})
