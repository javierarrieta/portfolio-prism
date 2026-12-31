import { afterEach, describe, expect, it, vi } from 'vitest'
import { cleanup, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { http, HttpResponse } from 'msw'
import MoveAssetDialog from '../../components/MoveAssetDialog'
import type { Asset, Portfolio } from '../../types'
import { server } from '../mocks/server'

const asset: Asset = {
  id: 11,
  portfolio_id: 1,
  symbol: 'AAPL',
  name: 'Apple Inc.',
  asset_type: 'STOCK',
  currency: 'USD',
  isin: null,
  transactions: [],
}

const source: Portfolio = {
  id: 1,
  name: 'Source Portfolio',
  currency: 'USD',
  base_currency: 'USD',
  assets: [asset],
}

const destination: Portfolio = {
  id: 2,
  name: 'Destination Portfolio',
  currency: 'USD',
  base_currency: 'EUR',
  assets: [],
}

const other: Portfolio = {
  id: 3,
  name: 'Other Portfolio',
  currency: 'GBP',
  base_currency: 'GBP',
  assets: [],
}

function renderDialog() {
  const onClose = vi.fn()
  const onSuccess = vi.fn().mockResolvedValue(undefined)
  const onRefresh = vi.fn().mockResolvedValue(undefined)
  render(
    <MoveAssetDialog
      asset={asset}
      sourcePortfolio={source}
      portfolios={[source, destination, other]}
      onClose={onClose}
      onSuccess={onSuccess}
      onRefresh={onRefresh}
    />,
  )
  return { onClose, onSuccess, onRefresh }
}

async function reviewDestination(user: ReturnType<typeof userEvent.setup>, survivor = 'destination') {
  await user.click(screen.getByRole('radio', { name: destination.name }))
  await user.selectOptions(screen.getByLabelText('Collision survivor'), survivor)
  await user.click(screen.getByRole('button', { name: 'Review move' }))
}

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
})

describe('MoveAssetDialog', () => {
  it('lists only other portfolios and requires a destination before review', async () => {
    let moveCalls = 0
    server.use(http.post('/api/portfolios/1/assets/11/move', () => {
      moveCalls += 1
      return HttpResponse.json({})
    }))
    const user = userEvent.setup()
    renderDialog()

    expect(screen.getByRole('radio', { name: destination.name })).toBeInTheDocument()
    expect(screen.getByRole('radio', { name: other.name })).toBeInTheDocument()
    expect(screen.queryByRole('radio', { name: source.name })).not.toBeInTheDocument()
    const review = screen.getByRole('button', { name: 'Review move' })
    expect(review).toBeDisabled()
    await user.click(review)
    expect(moveCalls).toBe(0)
  })

  it('shows the confirmation contract without making a request', async () => {
    let moveCalls = 0
    server.use(http.post('/api/portfolios/1/assets/11/move', () => {
      moveCalls += 1
      return HttpResponse.json({})
    }))
    const user = userEvent.setup()
    renderDialog()
    await reviewDestination(user, 'source')

    expect(screen.getByText('Source base currency: USD')).toBeInTheDocument()
    expect(screen.getByText('Destination base currency: EUR')).toBeInTheDocument()
    expect(screen.getByText(/Source asset survives/)).toBeInTheDocument()
    expect(screen.getByText(/If no collision exists, the source asset survives/)).toBeInTheDocument()
    expect(screen.getByText(/exact duplicate split/i)).toBeInTheDocument()
    expect(screen.getByText(/realized P&L/)).toBeInTheDocument()
    expect(screen.getByText(/Cross-currency move/)).toBeInTheDocument()
    expect(moveCalls).toBe(0)
  })

  it('cancel and close do not call the API or onSuccess', async () => {
    const user = userEvent.setup()
    const { onClose, onSuccess } = renderDialog()
    await user.click(screen.getByRole('button', { name: 'Cancel' }))
    expect(onClose).toHaveBeenCalledTimes(1)
    expect(onSuccess).not.toHaveBeenCalled()
  })

  it('confirm sends the exact body and awaits onSuccess', async () => {
    let sent: unknown
    server.use(http.post('/api/portfolios/1/assets/11/move', async ({ request }) => {
      sent = await request.json()
      return HttpResponse.json({ surviving_asset_id: 11, merged: false })
    }))
    const user = userEvent.setup()
    const { onClose, onSuccess } = renderDialog()
    await reviewDestination(user, 'source')
    await user.click(screen.getByRole('button', { name: 'Confirm move' }))

    await waitFor(() => expect(onSuccess).toHaveBeenCalledWith(destination.id))
    expect(sent).toEqual({ destination_portfolio_id: destination.id, collision_survivor: 'source' })
    expect(onClose).toHaveBeenCalled()
  })

  it('shows a 409 detail, refreshes, and leaves Confirm usable without success', async () => {
    server.use(http.post('/api/portfolios/1/assets/11/move', () => HttpResponse.json(
      { error: 'ambiguous_identity', detail: 'The collision set changed', transactions: null },
      { status: 409 },
    )))
    const user = userEvent.setup()
    const { onClose, onSuccess, onRefresh } = renderDialog()
    await reviewDestination(user)
    await user.click(screen.getByRole('button', { name: 'Confirm move' }))

    expect(await screen.findByRole('alert')).toHaveTextContent('The collision set changed')
    expect(onRefresh).toHaveBeenCalledTimes(1)
    expect(onSuccess).not.toHaveBeenCalled()
    expect(onClose).not.toHaveBeenCalled()
    expect(screen.getByRole('button', { name: 'Confirm move' })).toBeEnabled()
  })
})
