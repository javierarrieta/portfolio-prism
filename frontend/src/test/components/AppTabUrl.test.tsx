import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { http, HttpResponse } from 'msw'
import App from '../../App'
import { server } from '../mocks/server'

describe('tab URL navigation', () => {
  beforeEach(() => window.history.replaceState({}, '', '/'))
  afterEach(() => { cleanup(); vi.restoreAllMocks() })

  it('opens a deep-linked tab and keeps its aria-current state', async () => {
    window.history.replaceState({}, '', '/?tab=report')
    render(<App />)
    await waitFor(() => expect(screen.getByRole('link', { name: 'Tax Report' })).toHaveAttribute('aria-current', 'page'))
    expect(window.location.search).toBe('?tab=report')
  })

  it('normalizes unknown and duplicate tabs to canonical URLs', async () => {
    window.history.replaceState({}, '', '/?tab=report&tab=garbage')
    render(<App />)
    await waitFor(() => expect(window.location.search).toBe('?tab=report'))
    expect(screen.getByRole('link', { name: 'Tax Report' })).toHaveAttribute('aria-current', 'page')
    cleanup()

    window.history.replaceState({}, '', '/?tab=garbage')
    render(<App />)
    await waitFor(() => expect(window.location.search).toBe(''))
    expect(screen.getByRole('link', { name: 'Dashboard' })).toHaveAttribute('aria-current', 'page')
  })

  it('pushes one history entry on a tab click and none on the active tab', async () => {
    const user = userEvent.setup()
    render(<App />)
    await screen.findAllByText('Test Portfolio')
    const report = screen.getByRole('link', { name: 'Tax Report' })
    const before = window.history.length

    await user.click(report)
    await waitFor(() => expect(window.location.search).toBe('?tab=report'))
    expect(window.history.length).toBe(before + 1)

    await user.click(screen.getByRole('link', { name: 'Tax Report' }))
    expect(window.history.length).toBe(before + 1)
  })

  it('leaves modified, middle and right clicks to the browser', async () => {
    render(<App />)
    await screen.findAllByText('Test Portfolio')
    const report = screen.getByRole('link', { name: 'Tax Report' })
    const before = window.history.length

    // jsdom logs a not-implemented navigation error for an unprevented anchor click; the
    // point of this case is that the app did not intercept/redirect, so cancel after the
    // React handler has run to keep the test output clean.
    const stopNavigation = (event: MouseEvent) => event.preventDefault()
    document.addEventListener('click', stopNavigation)
    try {
      fireEvent.click(report, { ctrlKey: true })
      fireEvent.click(report, { button: 1 })
      fireEvent.click(report, { button: 2 })
    } finally {
      document.removeEventListener('click', stopNavigation)
    }

    expect(window.location.search).toBe('')
    expect(window.history.length).toBe(before)
    expect(screen.getByRole('link', { name: 'Dashboard' })).toHaveAttribute('aria-current', 'page')
  })

  it('restores a saved sign-in destination when the arrival URL has no tab', async () => {
    window.sessionStorage.setItem('portfolio-prism:return-to', '/?tab=statement')
    render(<App />)

    await waitFor(() => expect(window.location.search).toBe('?tab=statement'))
    expect(screen.getByRole('link', { name: 'Printable Statement' })).toHaveAttribute('aria-current', 'page')
    expect(window.sessionStorage.getItem('portfolio-prism:return-to')).toBeNull()
  })

  it('lets an explicit tab in the arrival URL win and clears the saved destination', async () => {
    window.sessionStorage.setItem('portfolio-prism:return-to', '/?tab=statement')
    window.history.replaceState({}, '', '/?tab=report')
    render(<App />)

    await waitFor(() => expect(screen.getByRole('link', { name: 'Tax Report' })).toHaveAttribute('aria-current', 'page'))
    expect(window.location.search).toBe('?tab=report')
    expect(window.sessionStorage.getItem('portfolio-prism:return-to')).toBeNull()
  })

  it('treats an empty tab parameter as tab-present and does not restore', async () => {
    window.sessionStorage.setItem('portfolio-prism:return-to', '/?tab=statement')
    window.history.replaceState({}, '', '/?tab=')
    render(<App />)

    await waitFor(() => expect(window.location.search).toBe(''))
    expect(screen.getByRole('link', { name: 'Dashboard' })).toHaveAttribute('aria-current', 'page')
    expect(window.sessionStorage.getItem('portfolio-prism:return-to')).toBeNull()
  })

  it('replaces the effective URL with the saved destination without merging arrival params', async () => {
    window.sessionStorage.setItem('portfolio-prism:return-to', '/?tab=report')
    window.history.replaceState({}, '', '/?foo=1')
    render(<App />)

    await waitFor(() => expect(window.location.search).toBe('?tab=report'))
    expect(window.location.search).not.toContain('foo')
  })

  it('applies a saved same-origin non-root pathname as an accepted residual', async () => {
    window.sessionStorage.setItem('portfolio-prism:return-to', '/other?tab=report')
    render(<App />)

    await waitFor(() => expect(window.location.pathname).toBe('/other'))
    expect(window.location.search).toBe('?tab=report')
    expect(screen.getByRole('link', { name: 'Tax Report' })).toHaveAttribute('aria-current', 'page')
  })

  it('accepts a saved destination that carries auth_error as an accepted residual', async () => {
    window.sessionStorage.setItem('portfolio-prism:return-to', '/?tab=report&auth_error=auth_failed')
    render(<App />)

    expect(await screen.findByText(/Sign-in failed/i)).toBeInTheDocument()
    await waitFor(() => expect(window.location.search).toBe('?tab=report'))
    expect(screen.getByRole('link', { name: 'Tax Report' })).toHaveAttribute('aria-current', 'page')
    expect(window.sessionStorage.getItem('portfolio-prism:return-to')).toBeNull()
  })

  it('closes an open sell P&L modal when popstate changes the tab', async () => {
    server.use(http.get('/api/portfolios/1/transactions', () => HttpResponse.json([
      { id: 10, asset_id: 1, type: 'SELL', quantity: '80.0', price: '130.0', fee: '0.0', date: '2024-12-01T00:00:00Z' },
    ])))
    const user = userEvent.setup()
    render(<App />)
    await user.click(await screen.findByText('Transaction Ledger'))
    await user.click(await screen.findByRole('button', { name: /realized P&L for AAPL/i }))
    await screen.findByRole('dialog')

    window.history.pushState({}, '', '/')
    window.dispatchEvent(new PopStateEvent('popstate'))

    await waitFor(() => expect(screen.queryByRole('dialog')).not.toBeInTheDocument())
    expect(screen.getByRole('link', { name: 'Dashboard' })).toHaveAttribute('aria-current', 'page')
  })
})
