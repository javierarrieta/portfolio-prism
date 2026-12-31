import { useState } from 'react'
import { apiFetch, API_BASE } from '../utils/apiFetch'
import type { Asset, Portfolio } from '../types'

interface MoveAssetDialogProps {
  asset: Asset
  sourcePortfolio: Portfolio
  portfolios: Portfolio[]
  onClose: () => void
  onSuccess: (destinationPortfolioId: number) => Promise<void>
  onRefresh: () => Promise<void>
}

type CollisionSurvivor = 'destination' | 'source'

interface MoveErrorBody {
  error?: string
  detail?: string
  transactions?: number | null
}

export default function MoveAssetDialog({
  asset,
  sourcePortfolio,
  portfolios,
  onClose,
  onSuccess,
  onRefresh,
}: MoveAssetDialogProps) {
  const [destinationId, setDestinationId] = useState<number | null>(null)
  const [collisionSurvivor, setCollisionSurvivor] = useState<CollisionSurvivor>('destination')
  const [showConfirmation, setShowConfirmation] = useState(false)
  const [confirming, setConfirming] = useState(false)
  const [error, setError] = useState<string | null>(null)

  const destination = portfolios.find((portfolio) => portfolio.id === destinationId) ?? null
  const otherPortfolios = portfolios.filter((portfolio) => portfolio.id !== sourcePortfolio.id)

  const review = () => {
    if (destinationId === null) return
    setError(null)
    setShowConfirmation(true)
  }

  const confirmMove = async () => {
    if (destination === null || confirming) return
    setConfirming(true)
    setError(null)
    try {
      const res = await apiFetch(`${API_BASE}/portfolios/${sourcePortfolio.id}/assets/${asset.id}/move`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          destination_portfolio_id: destination.id,
          collision_survivor: collisionSurvivor,
        }),
      })
      if (!res.ok) {
        const body = await res.json().catch(() => null) as MoveErrorBody | null
        if (res.status === 409) {
          // The server found a changed collision set or another conflict.  Refresh before
          // allowing another attempt, but preserve the server's explanation if refresh fails.
          try {
            await onRefresh()
          } catch {
            // The response detail is still the most useful next action for the user.
          }
        }
        setError(typeof body?.detail === 'string' && body.detail
          ? body.detail
          : 'Failed to move asset')
        return
      }
      await onSuccess(destination.id)
      onClose()
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : 'Failed to move asset')
    } finally {
      setConfirming(false)
    }
  }

  if (showConfirmation && destination !== null) {
    const crossCurrency = sourcePortfolio.base_currency !== destination.base_currency
    return (
      <div role="dialog" aria-modal="true" aria-label="Confirm move asset" style={dialogStyle}>
        <div className="glass-card modal-card" style={cardStyle}>
          <h3>Confirm move {asset.symbol}</h3>
          <p>Source: {sourcePortfolio.name}</p>
          <p>Source base currency: {sourcePortfolio.base_currency}</p>
          <p>Destination: {destination.name}</p>
          <p>Destination base currency: {destination.base_currency}</p>
          <p>
            Selected policy: {collisionSurvivor === 'source'
              ? 'Source asset survives'
              : 'Destination asset survives'}.
          </p>
          <p>If no collision exists, the source asset survives.</p>
          <p>
            BUY, SELL, and SPLIT history keeps its provenance. Exact duplicate split rows collapse
            to the surviving asset&apos;s row; other splits move with their original provenance.
          </p>
          <p>
            Merging can change historical realized P&amp;L, cost basis, lot attribution, and
            open/unrealized figures.
          </p>
          {crossCurrency && (
            <p role="note">
              Cross-currency move: reports will use {destination.base_currency} as the base currency.
              Stored transaction values are not rewritten.
            </p>
          )}
          {error !== null && <div role="alert">{error}</div>}
          <div style={buttonRowStyle}>
            <button type="button" className="btn btn-secondary" onClick={() => setShowConfirmation(false)} disabled={confirming}>
              Back
            </button>
            <button type="button" className="btn btn-secondary" onClick={onClose} disabled={confirming}>
              Cancel
            </button>
            <button type="button" className="btn btn-primary" onClick={confirmMove} disabled={confirming}>
              Confirm move
            </button>
          </div>
        </div>
      </div>
    )
  }

  return (
    <div role="dialog" aria-modal="true" aria-label="Move asset" style={dialogStyle}>
      <div className="glass-card modal-card" style={cardStyle}>
        <h3>Move {asset.symbol} to another portfolio</h3>
        <p>Source: {sourcePortfolio.name}</p>
        <form onSubmit={(event) => { event.preventDefault(); review() }}>
          <fieldset>
            <legend>Destination portfolio</legend>
            {otherPortfolios.length === 0 && <p>There are no other portfolios to move this asset to.</p>}
            {otherPortfolios.map((portfolio) => (
              <label key={portfolio.id} style={choiceStyle}>
                <input
                  type="radio"
                  name="destination"
                  value={portfolio.id}
                  checked={destinationId === portfolio.id}
                  onChange={() => setDestinationId(portfolio.id)}
                />
                {portfolio.name}
              </label>
            ))}
          </fieldset>
          <label htmlFor="collision-survivor">Collision survivor</label>
          <select
            id="collision-survivor"
            className="form-control"
            value={collisionSurvivor}
            onChange={(event) => setCollisionSurvivor(event.target.value as CollisionSurvivor)}
          >
            <option value="destination">Destination asset survives</option>
            <option value="source">Source asset survives</option>
          </select>
          {error !== null && <div role="alert">{error}</div>}
          <div style={buttonRowStyle}>
            <button type="button" className="btn btn-secondary" onClick={onClose}>Cancel</button>
            <button type="submit" className="btn btn-primary" disabled={destinationId === null}>Review move</button>
          </div>
        </form>
      </div>
    </div>
  )
}

const dialogStyle = {
  position: 'fixed' as const,
  inset: 0,
  background: 'rgba(0,0,0,0.6)',
  display: 'flex',
  justifyContent: 'center',
  alignItems: 'center',
  zIndex: 100,
}

const cardStyle = {
  width: '520px',
  maxWidth: 'calc(100vw - 32px)',
  background: '#121929',
  padding: '24px',
}

const buttonRowStyle = {
  display: 'flex',
  gap: '8px',
  justifyContent: 'flex-end',
  marginTop: '20px',
}

const choiceStyle = {
  display: 'block',
  margin: '8px 0',
}
