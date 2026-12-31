import { describe, it, expect, vi } from 'vitest'
import { render, screen, fireEvent, within } from '@testing-library/react'
import TransactionLedger from '../../components/TransactionLedger'
import type { Asset, Transaction } from '../../types'

const assets: Asset[] = [
  { id: 1, portfolio_id: 1, symbol: 'AAPL', name: 'Apple Inc.', asset_type: 'STOCK', currency: 'USD', isin: null, transactions: [] },
]

const txs: Transaction[] = [
  { id: 10, asset_id: 1, type: 'SELL', quantity: 80, price: 130, fee: 0, date: '2024-12-01T00:00:00Z', provenance_portfolio_id: 7, provenance_portfolio_name: 'Origin' },
  { id: 11, asset_id: 1, type: 'BUY', quantity: 60, price: 100, fee: 0, date: '2024-01-01T00:00:00Z', provenance_portfolio_id: 1, provenance_portfolio_name: 'Origin' },
  { id: 12, asset_id: 1, type: 'SPLIT', quantity: 2, price: 1, fee: 0, date: '2024-06-01T00:00:00Z', provenance_portfolio_id: 1, provenance_portfolio_name: 'Origin' },
]

const noop = async () => {}

const renderLedger = (onSelectSell = vi.fn()) => {
  render(
    <TransactionLedger
      transactions={txs}
      assets={assets}
      onDeleteTransaction={noop}
      onSelectSell={onSelectSell}
    />,
  )
  return onSelectSell
}

describe('TransactionLedger', () => {
  it('renders every transaction', () => {
    renderLedger()
    expect(screen.getAllByRole('row')).toHaveLength(4)
  })

  it('shows the immutable portfolio origin for each transaction', () => {
    renderLedger()
    expect(screen.getByText('Origin (#7)')).toBeInTheDocument()
    expect(screen.getAllByText('Origin (#1)')).toHaveLength(2)
  })

  it('offers a realized P&L control on a SELL row and fires with its id', () => {
    const onSelectSell = renderLedger()
    const btn = screen.getByRole('button', { name: /realized P&L for AAPL/i })
    fireEvent.click(btn)
    expect(onSelectSell).toHaveBeenCalledWith(10)
  })

  it('offers no P&L control on BUY or SPLIT rows', () => {
    renderLedger()
    expect(screen.getAllByRole('button', { name: /realized P&L/i })).toHaveLength(1)
  })

  it('clicking a SELL row body also opens the breakdown', () => {
    const onSelectSell = renderLedger()
    fireEvent.click(screen.getByText('SELL'))
    expect(onSelectSell).toHaveBeenCalledWith(10)
  })

  it('clicking a BUY row body does nothing', () => {
    const onSelectSell = renderLedger()
    fireEvent.click(screen.getByText('BUY'))
    expect(onSelectSell).not.toHaveBeenCalled()
  })

  it('still renders the delete control for every row', () => {
    renderLedger()
    expect(screen.getAllByTitle('Delete transaction')).toHaveLength(3)
  })

  it('right-aligns quantity, price, fee and total, and nothing else', () => {
    // The four figures a reader compares down the page. The date, symbol, type and the
    // action column stay on the left edge -- right-aligning a button column is how a
    // blanket rule goes wrong.
    renderLedger()
    expect(
      screen.getAllByRole('columnheader').map((th) => `${th.textContent}=${th.classList.contains('num') ? 'right' : 'left'}`),
    ).toEqual([
      'Date & Time=left', 'Asset Symbol=left', 'Type=left',
      'Quantity=right', 'Price=right', 'Fee=right', 'Total Cost/Proceeds=right', 'Origin=left', 'Action=left',
    ])
    expect(
      screen.getAllByRole('row').slice(1).map((row) =>
        within(row).getAllByRole('cell').map((td) => td.classList.contains('num')),
      ),
    ).toEqual([
      [false, false, false, true, true, true, true, false, false],
      [false, false, false, true, true, true, true, false, false],
      [false, false, false, true, true, true, true, false, false],
    ])
  })

  it('uses one quantity scale across the column while keeping money scales per currency', () => {
    const mixedAssets: Asset[] = [
      ...assets,
      { id: 2, portfolio_id: 1, symbol: 'BTC', name: 'Bitcoin', asset_type: 'CRYPTO', currency: 'BTC', isin: null, transactions: [] },
    ]
    const mixedTxs: Transaction[] = [
      { id: 20, asset_id: 1, type: 'BUY', quantity: 100, price: 100, fee: 1.5, date: '2024-01-01T00:00:00Z', provenance_portfolio_id: 1, provenance_portfolio_name: 'Origin' },
      { id: 21, asset_id: 2, type: 'BUY', quantity: 0.00000001, price: 60000, fee: 0.00000001, date: '2024-01-02T00:00:00Z', provenance_portfolio_id: 1, provenance_portfolio_name: 'Origin' },
    ]
    render(
      <TransactionLedger
        transactions={mixedTxs}
        assets={mixedAssets}
        onDeleteTransaction={noop}
        onSelectSell={vi.fn()}
      />,
    )
    const cells = screen.getAllByRole('row').slice(1).map((row) =>
      within(row).getAllByRole('cell').map((td) => td.textContent),
    )
    expect(cells[0][3]).toBe('100.00000000')
    expect(cells[1][3]).toBe('0.00000001')
    expect(cells[0][4]).toBe('$100.00')
    expect(cells[0][5]).toBe('$1.50')
    expect(cells[0][6]).toBe('$10,001.50')
    expect(cells[1][4]).toBe('₿ 60,000.00')
    expect(cells[1][5]).toBe('₿ 0.00000001')
    expect(cells[1][6]).toBe('₿ 0.00060001')
  })
})