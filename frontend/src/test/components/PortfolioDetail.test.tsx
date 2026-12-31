import { describe, it, expect, vi } from 'vitest'
import { render, screen, fireEvent, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import PortfolioDetail from '../../components/PortfolioDetail'
import type { Portfolio, TaxSummary } from '../../types'

const mockPortfolio: Portfolio = {
  id: 1,
  name: 'Test Portfolio',
  description: 'A test portfolio',
  currency: 'USD',
  base_currency: 'USD',
  assets: [
    {
      id: 1,
      portfolio_id: 1,
      symbol: 'AAPL',
      name: 'Apple Inc.',
      asset_type: 'STOCK',
      sector: 'Technology',
      currency: 'USD',
      isin: null,
      transactions: [],
    },
  ],
}

const mockTaxSummary: TaxSummary = {
  assets: [
    {
      symbol: 'AAPL',
      asset_type: 'STOCK',
      current_shares: 100,
      average_cost: 150,
      current_price: 175,
      total_cost: 15000,
      market_value: 17500,
      unrealized_pnl: 2500,
      unrealized_roi: 0.1667,
      realized_pnl: 0,
      tax_lots: [],
    },
  ],
  currency: 'USD',
  total_portfolio_value: 17500,
  total_realized_pnl: 0,
  total_unrealized_pnl: 2500,
}

const emptyTaxSummary: TaxSummary = {
  assets: [],
  currency: 'USD',
  total_portfolio_value: 0,
  total_realized_pnl: 0,
  total_unrealized_pnl: 0,
}

const noop = async () => {}

/** The ambiguous answer the route gives for a multi-listing ISIN: three nulls and the list. */
const ambiguousLookupBody = () => ({
  symbol: null,
  name: null,
  asset_type: null,
  candidates: [
    { provider_symbol: 'VWCE.DE', exch_code: 'GY', name: 'Vanguard FTSE All-World' },
    { provider_symbol: 'VWCE.F', exch_code: 'GF', name: 'Vanguard FTSE All-World' },
    { provider_symbol: 'VWCE.AS', exch_code: 'NA', name: 'Vanguard FTSE All-World' },
  ],
})

/** The add-asset modal's controls carry no `htmlFor`, so the label's own group is walked. */
function formGroupFor(label: string): HTMLElement | null | undefined {
  const labelEl = Array.from(document.querySelectorAll('.form-group label')).find(el =>
    el.textContent?.startsWith(label)
  )
  return labelEl?.parentElement
}
const formInputFor = (label: string) =>
  formGroupFor(label)?.querySelector('input') as HTMLInputElement
const formSelectFor = (label: string) =>
  formGroupFor(label)?.querySelector('select') as HTMLSelectElement

describe('PortfolioDetail', () => {
  it('shows "Log Transaction" button when assets exist', () => {
    render(
      <PortfolioDetail
        onFetchPortfolioData={noop}
        portfolio={mockPortfolio}
        taxSummary={mockTaxSummary}
        onAddAsset={noop}
        onDeleteAsset={noop} onMoveAsset={noop}
        onDeletePortfolio={noop}
        onAddTransaction={noop}
        strategy="FIFO"
        setStrategy={() => {}}
        thresholdDays={30}
        setThresholdDays={() => {}}
      />
    )

    expect(screen.getByText('Log Transaction')).toBeVisible()
  })

  it('hides "Log Transaction" button when no assets exist', () => {
    render(
      <PortfolioDetail
        onFetchPortfolioData={noop}
        portfolio={{ ...mockPortfolio, assets: [] }}
        taxSummary={emptyTaxSummary}
        onAddAsset={noop}
        onDeleteAsset={noop} onMoveAsset={noop}
        onDeletePortfolio={noop}
        onAddTransaction={noop}
        strategy="FIFO"
        setStrategy={() => {}}
        thresholdDays={30}
        setThresholdDays={() => {}}
      />
    )

    expect(screen.queryByText('Log Transaction')).not.toBeInTheDocument()
  })

  it('shows "Add Asset Symbol" button always', () => {
    render(
      <PortfolioDetail
        onFetchPortfolioData={noop}
        portfolio={{ ...mockPortfolio, assets: [] }}
        taxSummary={emptyTaxSummary}
        onAddAsset={noop}
        onDeleteAsset={noop} onMoveAsset={noop}
        onDeletePortfolio={noop}
        onAddTransaction={noop}
        strategy="FIFO"
        setStrategy={() => {}}
        thresholdDays={30}
        setThresholdDays={() => {}}
      />
    )

    expect(screen.getByText('Add Asset Symbol')).toBeVisible()
  })

  it('opens transaction modal when "Log Transaction" is clicked', async () => {
    const user = userEvent.setup()
    render(
      <PortfolioDetail
        onFetchPortfolioData={noop}
        portfolio={mockPortfolio}
        taxSummary={mockTaxSummary}
        onAddAsset={noop}
        onDeleteAsset={noop} onMoveAsset={noop}
        onDeletePortfolio={noop}
        onAddTransaction={noop}
        strategy="FIFO"
        setStrategy={() => {}}
        thresholdDays={30}
        setThresholdDays={() => {}}
      />
    )

    await user.click(screen.getByText('Log Transaction'))

    expect(screen.getByText('Log Buy/Sell/Split Transaction')).toBeVisible()
  })

  it('opens asset modal when "Add Asset Symbol" is clicked', async () => {
    const user = userEvent.setup()
    render(
      <PortfolioDetail
        onFetchPortfolioData={noop}
        portfolio={{ ...mockPortfolio, assets: [] }}
        taxSummary={emptyTaxSummary}
        onAddAsset={noop}
        onDeleteAsset={noop} onMoveAsset={noop}
        onDeletePortfolio={noop}
        onAddTransaction={noop}
        strategy="FIFO"
        setStrategy={() => {}}
        thresholdDays={30}
        setThresholdDays={() => {}}
      />
    )

    await user.click(screen.getByText('Add Asset Symbol'))

    expect(screen.getByText('Register New Asset Symbol')).toBeVisible()
  })

  it('renders tax lot details when asset row is expanded', () => {
    const taxSummaryWithLots: TaxSummary = {
      assets: [
        {
          symbol: 'AAPL',
          asset_type: 'STOCK',
          current_shares: 100,
          average_cost: 150,
          current_price: 175,
          total_cost: 15000,
          market_value: 17500,
          unrealized_pnl: 2500,
          unrealized_roi: 0.1667,
          realized_pnl: 0,
          tax_lots: [
            {
              buy_transaction_id: 1,
              buy_date: '2024-01-15T00:00:00Z',
              buy_provenance_portfolio_id: 1,
              buy_provenance_portfolio_name: 'Origin',
              buy_price: 150,
              original_qty: 50,
              remaining_qty: 30,
              latent_gain_loss: 750,
              latent_roi: 0.1667,
            },
          ],
        },
      ],
      currency: 'USD',
      total_portfolio_value: 17500,
      total_realized_pnl: 0,
      total_unrealized_pnl: 2500,
    }

    render(
      <PortfolioDetail
        onFetchPortfolioData={noop}
        portfolio={mockPortfolio}
        taxSummary={taxSummaryWithLots}
        onAddAsset={noop}
        onDeleteAsset={noop} onMoveAsset={noop}
        onDeletePortfolio={noop}
        onAddTransaction={noop}
        strategy="FIFO"
        setStrategy={() => {}}
        thresholdDays={30}
        setThresholdDays={() => {}}
      />
    )

    const aaplRow = screen.getByText('AAPL').closest('tr')
    expect(aaplRow).toBeDefined()
    const expandButton = aaplRow!.querySelector('button')
    expect(expandButton).toBeDefined()
    fireEvent.click(expandButton!)
    expect(screen.getByText('Tax Lots (Unrealized Profit Details)')).toBeVisible()

    // The two quantity columns must read from two different fields. The engine used to
    // send the same already-decremented number for both, so the fixture gives them
    // different values (remaining 30, original 50) and the cells are asserted -- without
    // these two lines, putting `lot.remaining_qty` back in the Original Qty cell is
    // invisible to the whole frontend suite.
    // Anchored on the header because the <h4> heading is a sibling of this inner table,
    // so `closest('table')` from it would land on the outer holdings table.
    const lotTable = screen.getByText('Original Qty').closest('table')!
    const lotCells = Array.from(lotTable.querySelectorAll('tbody tr td')).map((td) => td.textContent)
    expect(lotCells[2]).toBe('30') // Remaining Qty  <- lot.remaining_qty
    expect(lotCells[3]).toBe('50') // Original Qty   <- lot.original_qty
    expect(lotCells[2]).not.toBe(lotCells[3])
  })

  it('shows empty state message when no assets are registered', () => {
    render(
      <PortfolioDetail
        onFetchPortfolioData={noop}
        portfolio={{ ...mockPortfolio, assets: [] }}
        taxSummary={emptyTaxSummary}
        onAddAsset={noop}
        onDeleteAsset={noop} onMoveAsset={noop}
        onDeletePortfolio={noop}
        onAddTransaction={noop}
        strategy="FIFO"
        setStrategy={() => {}}
        thresholdDays={30}
        setThresholdDays={() => {}}
      />
    )

    expect(
      screen.getByText('No assets registered yet. Click "Add Asset Symbol" to begin.')
    ).toBeVisible()
  })

  it('allows selecting BUY or SELL in transaction modal', async () => {
    const user = userEvent.setup()
    render(
      <PortfolioDetail
        onFetchPortfolioData={noop}
        portfolio={mockPortfolio}
        taxSummary={mockTaxSummary}
        onAddAsset={noop}
        onDeleteAsset={noop} onMoveAsset={noop}
        onDeletePortfolio={noop}
        onAddTransaction={noop}
        strategy="FIFO"
        setStrategy={() => {}}
        thresholdDays={30}
        setThresholdDays={() => {}}
      />
    )

    await user.click(screen.getByText('Log Transaction'))
    expect(screen.getByText('Log Buy/Sell/Split Transaction')).toBeVisible()

    const buyOption = screen.getByText('BUY')
    const typeSelect = buyOption.closest('select') as HTMLSelectElement
    expect(typeSelect).toBeDefined()
    expect(typeSelect.value).toBe('BUY')

    await user.selectOptions(typeSelect, 'SELL')
    expect(typeSelect.value).toBe('SELL')
  })

  it('allows selecting SPLIT in transaction modal and hides fee', async () => {
    const user = userEvent.setup()
    render(
      <PortfolioDetail
        onFetchPortfolioData={noop}
        portfolio={mockPortfolio}
        taxSummary={mockTaxSummary}
        onAddAsset={noop}
        onDeleteAsset={noop} onMoveAsset={noop}
        onDeletePortfolio={noop}
        onAddTransaction={noop}
        strategy="FIFO"
        setStrategy={() => {}}
        thresholdDays={30}
        setThresholdDays={() => {}}
      />
    )

    await user.click(screen.getByText('Log Transaction'))
    expect(screen.getByText('Log Buy/Sell/Split Transaction')).toBeVisible()

    const buyOption = screen.getByText('BUY')
    const typeSelect = buyOption.closest('select') as HTMLSelectElement
    await user.selectOptions(typeSelect, 'SPLIT')
    expect(typeSelect.value).toBe('SPLIT')

    expect(screen.getByText(/Shares after : Shares before/i)).toBeVisible()
    expect(screen.queryByText(/Transaction Fee/i)).not.toBeInTheDocument()
  })

  it('calls onAddTransaction when transaction form is submitted', async () => {
    const user = userEvent.setup()
    const onAddTransaction = vi.fn().mockResolvedValue(undefined)

    render(
      <PortfolioDetail
        onFetchPortfolioData={noop}
        portfolio={mockPortfolio}
        taxSummary={mockTaxSummary}
        onAddAsset={noop}
        onDeleteAsset={noop} onMoveAsset={noop}
        onDeletePortfolio={noop}
        onAddTransaction={onAddTransaction}
        strategy="FIFO"
        setStrategy={() => {}}
        thresholdDays={30}
        setThresholdDays={() => {}}
      />
    )

    // Open the transaction modal
    await user.click(screen.getAllByText('Log Transaction')[0])
    expect(screen.getByText('Log Buy/Sell/Split Transaction')).toBeVisible()

    // Select asset
    const aaplOption = screen.getByText('AAPL (Apple Inc.)')
    const assetSelect = aaplOption.closest('select') as HTMLSelectElement
    await user.selectOptions(assetSelect, '1')

    // Find the form and submit button within it
    const form = document.querySelector('form')
    expect(form).toBeDefined()
    const submitBtn = form!.querySelector('button[type="submit"]')
    expect(submitBtn).toBeDefined()

    // Set values on controlled inputs and dispatch React-compatible events
    const spinbuttons = screen.getAllByRole('spinbutton') as HTMLInputElement[]
    const quantityInput = spinbuttons[0]
    const priceInput = spinbuttons[1]

    // Simulate React's onChange by setting value and dispatching input event
    const nativeInputValueSetter = Object.getOwnPropertyDescriptor(
      window.HTMLInputElement.prototype, 'value'
    )?.set
    nativeInputValueSetter?.call(quantityInput, '10')
    quantityInput.dispatchEvent(new Event('input', { bubbles: true }))
    quantityInput.dispatchEvent(new Event('change', { bubbles: true }))

    nativeInputValueSetter?.call(priceInput, '180')
    priceInput.dispatchEvent(new Event('input', { bubbles: true }))
    priceInput.dispatchEvent(new Event('change', { bubbles: true }))

    await user.click(submitBtn!)

    expect(onAddTransaction).toHaveBeenCalledWith(1, expect.objectContaining({
      type: 'BUY',
      quantity: '10',
      price: '180',
    }))
  })

  it('canonicalizes money to the decimal string the API accepts, and refuses what it cannot take', async () => {
    // The API refuses a JSON number for these fields (`strict_decimal_json`) and it also
    // refuses exponent form, a decimal comma and more than twelve fractional digits. This
    // form posts the contents of a text box, so without `parseDecimal` a `1e3` typed into a
    // `type="number"` input arrived as a 422 carrying serde's sentence. Same rule as the CSV
    // importer, now one function.
    const user = userEvent.setup()
    const onAddTransaction = vi.fn().mockResolvedValue(undefined)

    const renderPanel = () =>
      render(
        <PortfolioDetail
          onFetchPortfolioData={noop}
          portfolio={mockPortfolio}
          taxSummary={mockTaxSummary}
          onAddAsset={noop}
          onDeleteAsset={noop} onMoveAsset={noop}
          onDeletePortfolio={noop}
          onAddTransaction={onAddTransaction}
          strategy="FIFO"
          setStrategy={() => {}}
          thresholdDays={30}
          setThresholdDays={() => {}}
        />
      )

    const openForm = async () => {
      await user.click(screen.getAllByText('Log Transaction')[0])
      const aaplOption = screen.getByText('AAPL (Apple Inc.)')
      await user.selectOptions(aaplOption.closest('select') as HTMLSelectElement, '1')
      const form = document.querySelector('form')!
      const spinbuttons = screen.getAllByRole('spinbutton') as HTMLInputElement[]
      return { submit: form.querySelector('button[type="submit"]')!, quantity: spinbuttons[0], price: spinbuttons[1] }
    }

    const setValue = (input: HTMLInputElement, value: string) => {
      Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, 'value')?.set?.call(input, value)
      input.dispatchEvent(new Event('input', { bubbles: true }))
      input.dispatchEvent(new Event('change', { bubbles: true }))
    }

    // Trailing zeros are dropped: what goes out is the canonical spelling, not the keystrokes.
    renderPanel()
    let { submit, quantity, price } = await openForm()
    setValue(price, '180')
    setValue(quantity, '10.50')
    await user.click(submit)
    expect(onAddTransaction).toHaveBeenCalledWith(1, expect.objectContaining({ quantity: '10.5' }))

    // `1e3` is a number to the input and is not a decimal string to the API. It is refused
    // here, in the form, rather than by a 422 the user has to decode.
    onAddTransaction.mockClear()
    renderPanel()
    ;({ submit, quantity, price } = await openForm())
    setValue(price, '180')
    setValue(quantity, '1e3')
    await user.click(submit)
    expect(onAddTransaction).not.toHaveBeenCalled()
    expect(screen.getByText(/must be a plain decimal/i)).toBeInTheDocument()
  })

  it('calls onAddTransaction with fee "0" when a valid SPLIT is submitted', async () => {
    const user = userEvent.setup()
    const onAddTransaction = vi.fn().mockResolvedValue(undefined)

    render(
      <PortfolioDetail
        onFetchPortfolioData={noop}
        portfolio={mockPortfolio}
        taxSummary={mockTaxSummary}
        onAddAsset={noop}
        onDeleteAsset={noop} onMoveAsset={noop}
        onDeletePortfolio={noop}
        onAddTransaction={onAddTransaction}
        strategy="FIFO"
        setStrategy={() => {}}
        thresholdDays={30}
        setThresholdDays={() => {}}
      />
    )

    await user.click(screen.getAllByText('Log Transaction')[0])
    expect(screen.getByText('Log Buy/Sell/Split Transaction')).toBeVisible()

    const typeSelect = screen.getByText('BUY').closest('select') as HTMLSelectElement
    await user.selectOptions(typeSelect, 'SPLIT')

    const aaplOption = screen.getByText('AAPL (Apple Inc.)')
    const assetSelect = aaplOption.closest('select') as HTMLSelectElement
    await user.selectOptions(assetSelect, '1')

    const form = document.querySelector('form')
    const submitBtn = form!.querySelector('button[type="submit"]')

    const spinbuttons = screen.getAllByRole('spinbutton') as HTMLInputElement[]
    const quantityInput = spinbuttons[0]
    const priceInput = spinbuttons[1]
    const nativeInputValueSetter = Object.getOwnPropertyDescriptor(
      window.HTMLInputElement.prototype, 'value'
    )?.set
    nativeInputValueSetter?.call(quantityInput, '2')
    quantityInput.dispatchEvent(new Event('input', { bubbles: true }))
    quantityInput.dispatchEvent(new Event('change', { bubbles: true }))
    nativeInputValueSetter?.call(priceInput, '1')
    priceInput.dispatchEvent(new Event('input', { bubbles: true }))
    priceInput.dispatchEvent(new Event('change', { bubbles: true }))

    await user.click(submitBtn!)

    expect(onAddTransaction).toHaveBeenCalledWith(1, expect.objectContaining({
      type: 'SPLIT',
      quantity: '2',
      price: '1',
      fee: '0',
    }))
  })

  it('shows an error and does not submit when a SPLIT has a non-positive ratio', async () => {
    const user = userEvent.setup()
    const onAddTransaction = vi.fn().mockResolvedValue(undefined)

    render(
      <PortfolioDetail
        onFetchPortfolioData={noop}
        portfolio={mockPortfolio}
        taxSummary={mockTaxSummary}
        onAddAsset={noop}
        onDeleteAsset={noop} onMoveAsset={noop}
        onDeletePortfolio={noop}
        onAddTransaction={onAddTransaction}
        strategy="FIFO"
        setStrategy={() => {}}
        thresholdDays={30}
        setThresholdDays={() => {}}
      />
    )

    await user.click(screen.getAllByText('Log Transaction')[0])
    expect(screen.getByText('Log Buy/Sell/Split Transaction')).toBeVisible()

    const typeSelect = screen.getByText('BUY').closest('select') as HTMLSelectElement
    await user.selectOptions(typeSelect, 'SPLIT')

    const aaplOption = screen.getByText('AAPL (Apple Inc.)')
    const assetSelect = aaplOption.closest('select') as HTMLSelectElement
    await user.selectOptions(assetSelect, '1')

    const form = document.querySelector('form')
    const submitBtn = form!.querySelector('button[type="submit"]')

    const spinbuttons = screen.getAllByRole('spinbutton') as HTMLInputElement[]
    const quantityInput = spinbuttons[0]
    const priceInput = spinbuttons[1]
    const nativeInputValueSetter = Object.getOwnPropertyDescriptor(
      window.HTMLInputElement.prototype, 'value'
    )?.set
    nativeInputValueSetter?.call(quantityInput, '0')
    quantityInput.dispatchEvent(new Event('input', { bubbles: true }))
    quantityInput.dispatchEvent(new Event('change', { bubbles: true }))
    nativeInputValueSetter?.call(priceInput, '1')
    priceInput.dispatchEvent(new Event('input', { bubbles: true }))
    priceInput.dispatchEvent(new Event('change', { bubbles: true }))

    await user.click(submitBtn!)

    expect(onAddTransaction).not.toHaveBeenCalled()
    expect(screen.getByText(/Split ratio must be positive/i)).toBeInTheDocument()
  })

  it('does not show Delete Portfolio button when portfolio has assets', () => {
    render(
      <PortfolioDetail
        onFetchPortfolioData={noop}
        portfolio={mockPortfolio}
        taxSummary={mockTaxSummary}
        onAddAsset={noop}
        onDeleteAsset={noop} onMoveAsset={noop}
        onDeletePortfolio={noop}
        onAddTransaction={noop}
        strategy="FIFO"
        setStrategy={() => {}}
        thresholdDays={30}
        setThresholdDays={() => {}}
      />
    )

    expect(screen.queryByText('Delete Portfolio')).not.toBeInTheDocument()
  })

  it('shows Delete Portfolio button when portfolio has no assets', () => {
    render(
      <PortfolioDetail
        onFetchPortfolioData={noop}
        portfolio={{ ...mockPortfolio, assets: [] }}
        taxSummary={emptyTaxSummary}
        onAddAsset={noop}
        onDeleteAsset={noop} onMoveAsset={noop}
        onDeletePortfolio={noop}
        onAddTransaction={noop}
        strategy="FIFO"
        setStrategy={() => {}}
        thresholdDays={30}
        setThresholdDays={() => {}}
      />
    )

    expect(screen.getByText('Delete Portfolio')).toBeInTheDocument()
  })

  it('includes ISIN field in the Add Asset modal', async () => {
    const onAddAsset = vi.fn().mockResolvedValue(undefined)
    render(
      <PortfolioDetail
        portfolio={mockPortfolio}
        taxSummary={mockTaxSummary}
        onAddAsset={onAddAsset}
        onDeleteAsset={noop} onMoveAsset={noop}
        onDeletePortfolio={noop}
        onFetchPortfolioData={noop}
        onAddTransaction={noop}
        strategy="FIFO"
        setStrategy={() => {}}
        thresholdDays={30}
        setThresholdDays={() => {}}
      />
    )

    const addButton = screen.getByText('Add Asset Symbol')
    fireEvent.click(addButton)

    expect(screen.getByPlaceholderText('e.g. US0378331005')).toBeInTheDocument()
  })

  it('does not prefill a symbol when the ISIN maps to several listings', async () => {
    // The route answers three nulls and a candidate list for a multi-listing ISIN, because
    // which of VWCE's venues is the user's is not a question it can answer. Filling the form
    // from `candidates[0]` would put the guess back on this side of the wire, and the user
    // would save an instrument nobody chose.
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      status: 200,
      json: async () => ambiguousLookupBody(),
    } as Response)
    vi.stubGlobal('fetch', fetchMock)

    try {
      render(
        <PortfolioDetail
          portfolio={{ ...mockPortfolio, assets: [] }}
          taxSummary={emptyTaxSummary}
          onAddAsset={noop}
          onDeleteAsset={noop} onMoveAsset={noop}
          onDeletePortfolio={noop}
          onFetchPortfolioData={noop}
          onAddTransaction={noop}
          strategy="FIFO"
          setStrategy={() => {}}
          thresholdDays={30}
          setThresholdDays={() => {}}
        />
      )

      fireEvent.click(screen.getByText('Add Asset Symbol'))
      const isinInput = screen.getByPlaceholderText('e.g. US0378331005') as HTMLInputElement
      fireEvent.change(isinInput, { target: { value: 'IE00BK5BQT80' } })

      // The count has to be named: "not found" would be wrong (it was found, three times) and
      // a bare "choose a listing" would not say how many there are to choose from.
      await waitFor(() =>
        expect(screen.getByText(/listed 3 times .*a listing must be chosen/i)).toBeVisible()
      )
      expect(String(fetchMock.mock.calls[0][0])).toContain('/api/assets/lookup?isin=IE00BK5BQT80')

      // Neither the symbol nor the name is filled, and the ISIN the user typed is kept.
      expect(formInputFor('Symbol').value).toBe('')
      expect(formInputFor('Name').value).toBe('')
      expect(isinInput.value).toBe('IE00BK5BQT80')
    } finally {
      vi.unstubAllGlobals()
    }
  })

  it('clears the symbol an earlier lookup filled when the next ISIN is ambiguous', async () => {
    // Two lookups in one form, which the fresh-form test above cannot see. The submit guard is
    // `if (!assetForm.symbol || !assetForm.name) return;`, so a pair left over from a previous
    // lookup both keeps Save enabled and pairs it with the new ISIN: `IE00BK5BQT80` stored
    // under `AAPL`, silently, which is the failure this whole change exists to remove. The
    // asset type goes back to the default with them, because it is echoed into tax summaries
    // and a fund's `ETF` beside a hand-typed `AAPL` is the same mistake one field over.
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const body = String(input).includes('US0378331005')
        ? { symbol: 'VUSA.DE', name: 'Vanguard S&P 500', asset_type: 'ETF', candidates: [] }
        : ambiguousLookupBody()
      return { ok: true, status: 200, json: async () => body } as Response
    })
    vi.stubGlobal('fetch', fetchMock)

    try {
      render(
        <PortfolioDetail
          portfolio={{ ...mockPortfolio, assets: [] }}
          taxSummary={emptyTaxSummary}
          onAddAsset={noop}
          onDeleteAsset={noop} onMoveAsset={noop}
          onDeletePortfolio={noop}
          onFetchPortfolioData={noop}
          onAddTransaction={noop}
          strategy="FIFO"
          setStrategy={() => {}}
          thresholdDays={30}
          setThresholdDays={() => {}}
        />
      )

      fireEvent.click(screen.getByText('Add Asset Symbol'))
      const isinInput = screen.getByPlaceholderText('e.g. US0378331005') as HTMLInputElement

      // 1. One listing: the form fills, as it always has.
      fireEvent.change(isinInput, { target: { value: 'US0378331005' } })
      await waitFor(() => expect(formInputFor('Symbol').value).toBe('VUSA.DE'))
      expect(formInputFor('Name').value).toBe('Vanguard S&P 500')
      expect(formSelectFor('Asset Type').value).toBe('ETF')

      // 2. The human edits the ISIN to one with several listings. None of what step 1 filled
      //    may survive it: nothing was chosen for this ISIN, so nothing may be offered —
      //    including its asset type, which would otherwise be stored as the ETF's.
      fireEvent.change(isinInput, { target: { value: 'IE00BK5BQT80' } })
      await waitFor(() => expect(screen.getByText(/listed 3 times/i)).toBeVisible())
      expect(formInputFor('Symbol').value).toBe('')
      expect(formInputFor('Name').value).toBe('')
      expect(formSelectFor('Asset Type').value).toBe('STOCK')
      expect(isinInput.value).toBe('IE00BK5BQT80')
    } finally {
      vi.unstubAllGlobals()
    }
  })

  it('names a failed lookup as a failure instead of saying the ISIN does not exist', async () => {
    // `lookupIsin` used to answer `null` for a `404` and for a dropped connection alike, so an
    // offline browser or a `5xx` produced "ISIN not found" — a verdict on data the server never
    // looked at, and a message that sends the user hunting for a typo. The outcome is now
    // discriminated; only a real `404` says "not found". Both failure shapes are exercised:
    // a rejected request, then a `500`.
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      if (String(input).includes('US0378331005')) throw new TypeError('Failed to fetch')
      return { ok: false, status: 500, json: async () => ({ error: 'internal' }) } as Response
    })
    vi.stubGlobal('fetch', fetchMock)

    try {
      render(
        <PortfolioDetail
          portfolio={{ ...mockPortfolio, assets: [] }}
          taxSummary={emptyTaxSummary}
          onAddAsset={noop}
          onDeleteAsset={noop} onMoveAsset={noop}
          onDeletePortfolio={noop}
          onFetchPortfolioData={noop}
          onAddTransaction={noop}
          strategy="FIFO"
          setStrategy={() => {}}
          thresholdDays={30}
          setThresholdDays={() => {}}
        />
      )

      fireEvent.click(screen.getByText('Add Asset Symbol'))
      const isinInput = screen.getByPlaceholderText('e.g. US0378331005') as HTMLInputElement

      fireEvent.change(isinInput, { target: { value: 'US0378331005' } })
      await waitFor(() => expect(screen.getByText(/lookup failed/i)).toBeVisible())
      expect(screen.queryByText(/ISIN not found/i)).not.toBeInTheDocument()
      expect(formInputFor('Symbol').value).toBe('')

      fireEvent.change(isinInput, { target: { value: 'IE00BK5BQT80' } })
      await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(2))
      await waitFor(() => expect(screen.getByText(/lookup failed/i)).toBeVisible())
      expect(screen.queryByText(/ISIN not found/i)).not.toBeInTheDocument()
    } finally {
      vi.unstubAllGlobals()
    }
  })

  it('right-aligns every figure column, in the holdings table and in the tax-lot table under it', () => {
    // Figures right, labels left -- the rule the printable statement already applies to its
    // own nine columns. The chevron and Actions columns are controls and the asset cell is a
    // label, so all three keep the left edge.
    const withLots: TaxSummary = {
      ...mockTaxSummary,
      assets: [{
        ...mockTaxSummary.assets[0],
        tax_lots: [{
          buy_transaction_id: 1, buy_date: '2024-01-01T00:00:00Z',
          buy_provenance_portfolio_id: 1, buy_provenance_portfolio_name: 'Origin', buy_price: 150,
          original_qty: 100, remaining_qty: 100, latent_gain_loss: 2500, latent_roi: 0.1667,
        }],
      }],
    }
    render(
      <PortfolioDetail
        onFetchPortfolioData={noop}
        portfolio={mockPortfolio}
        taxSummary={withLots}
        onAddAsset={noop}
        onDeleteAsset={noop} onMoveAsset={noop}
        onDeletePortfolio={noop}
        onAddTransaction={noop}
        strategy="FIFO"
        setStrategy={() => {}}
        thresholdDays={30}
        setThresholdDays={() => {}}
      />,
    )
    const map = () => screen.getAllByRole('columnheader')
      .map((th) => `${th.textContent}=${th.classList.contains('num') ? 'right' : 'left'}`)
    expect(map()).toEqual([
      '=left', 'Asset / Symbol=left', 'Type=left', 'Holdings=right', 'Avg. Cost=right',
      'Price=right', 'Market Value=right', 'Realized P&L=right', 'Unrealized P&L=right',
      'Latent ROI=right', 'Actions=left',
    ])
    const holdingsRow = within(screen.getAllByRole('table')[0]).getAllByRole('row')[1]
    expect(within(holdingsRow).getAllByRole('cell').map((td) => td.classList.contains('num')))
      .toEqual([false, false, false, true, true, true, true, true, true, true, false])

    // The tax-lot table exists only under an expanded row, and its Buy Date is a date while
    // everything else in it is a figure.
    fireEvent.click(document.querySelector('tbody tr td button')!)
    expect(map().slice(11)).toEqual([
      'Buy Date=left', 'Buy Price=right', 'Remaining Qty=right', 'Original Qty=right',
      'Latent Profit/Loss=right', 'Latent ROI=right',
    ])
    const lotsTable = screen.getAllByRole('table')[1]
    const lotRow = within(lotsTable).getAllByRole('row')[1]
    expect(within(lotRow).getAllByRole('cell').map((td) => td.classList.contains('num')))
      .toEqual([false, true, true, true, true, true])
  })
})
