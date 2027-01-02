import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { http, HttpResponse } from 'msw'
import App from '../../App'
import { server } from '../mocks/server'

const KEY = 'portfolio-prism:selected-portfolio'

describe('remembered portfolio selection', () => {
  beforeEach(() => {
    window.localStorage.clear()
    window.history.replaceState({}, '', '/')
  })
  afterEach(() => {
    cleanup()
    vi.restoreAllMocks()
    vi.unstubAllGlobals()
  })

  it('selects the stored portfolio after the list loads', async () => {
    window.localStorage.setItem(KEY, '2')
    render(<App />)
    await waitFor(() => expect(screen.getByRole('combobox')).toHaveValue('2'))
    expect(window.localStorage.getItem(KEY)).toBe('2')
  })

  it('ignores a stale stored id, makes zero requests for it, and removes the key', async () => {
    const seen: string[] = []
    server.use(
      http.get('/api/portfolios/:id/performance', ({ params }) => {
        seen.push(String(params.id))
        return HttpResponse.json({ metrics: { portfolio_value: 5000 } })
      }),
    )
    window.localStorage.setItem(KEY, '999')
    render(<App />)

    await waitFor(() => expect(screen.getByRole('combobox')).toHaveValue('1'))
    expect(seen).not.toContain('999')
    expect(window.localStorage.getItem(KEY)).toBeNull()
  })

  it('removes a malformed stored value on a successful list load', async () => {
    window.localStorage.setItem(KEY, '007')
    render(<App />)
    await waitFor(() => expect(screen.getByRole('combobox')).toHaveValue('1'))
    expect(window.localStorage.getItem(KEY)).toBeNull()
  })

  it('leaves the stored value untouched when the portfolio list request fails', async () => {
    server.use(http.get('/api/portfolios', () => new HttpResponse(null, { status: 500 })))
    window.localStorage.setItem(KEY, '2')
    render(<App />)

    expect(await screen.findByText(/Failed to fetch portfolios/i)).toBeInTheDocument()
    expect(screen.getByText('No Portfolio Active')).toBeInTheDocument()
    expect(window.localStorage.getItem(KEY)).toBe('2')
  })

  it('renders the first portfolio when reading storage throws', async () => {
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => {
      throw new Error('localStorage is blocked')
    })
    render(<App />)

    await waitFor(() => expect(screen.getByRole('combobox')).toHaveValue('1'))
    expect(screen.getAllByText('Test Portfolio').length).toBeGreaterThan(0)
  })

  it('creates a portfolio after a failed list load and runs its detail fetch', async () => {
    let listCalls = 0
    const detailIds: string[] = []
    server.use(
      http.post('/api/portfolios', () => HttpResponse.json(
        { id: 3, name: 'Created', description: '', currency: 'USD', assets: [] },
        { status: 201 },
      )),
      http.get('/api/portfolios', () => {
        listCalls += 1
        if (listCalls === 1) return new HttpResponse(null, { status: 500 })
        return HttpResponse.json([
          { id: 1, name: 'Test Portfolio', description: '', currency: 'USD', assets: [] },
          { id: 3, name: 'Created', description: '', currency: 'USD', assets: [] },
        ])
      }),
      http.get('/api/portfolios/:id/performance', ({ params }) => {
        detailIds.push(String(params.id))
        return HttpResponse.json({ metrics: { portfolio_value: 5000 } })
      }),
    )
    const user = userEvent.setup()
    render(<App />)
    expect(await screen.findByText(/Failed to fetch portfolios/i)).toBeInTheDocument()

    await user.click(screen.getByRole('button', { name: 'New Portfolio' }))
    await user.type(screen.getByPlaceholderText(/Long-term Growth/), 'Created')
    await user.click(screen.getByRole('button', { name: 'Create Portfolio' }))

    await waitFor(() => expect(screen.getByRole('combobox')).toHaveValue('3'))
    expect(window.localStorage.getItem(KEY)).toBe('3')
    await waitFor(() => expect(detailIds).toContain('3'))
  })

  it('persists the demo-fund selection key', async () => {
    let created = false
    server.use(
      http.post('/api/portfolios', () => {
        created = true
        return HttpResponse.json(
          { id: 3, name: 'Global Retirement Fund', description: 'Demo', currency: 'USD', assets: [] },
          { status: 201 },
        )
      }),
      http.get('/api/portfolios', () => HttpResponse.json(created
        ? [{ id: 3, name: 'Global Retirement Fund', description: 'Demo', currency: 'USD', assets: [] }]
        : [])),
    )
    render(<App />)
    fireEvent.click(await screen.findByText('Load Demo Fund'))

    await waitFor(() => expect(screen.getByRole('combobox')).toHaveValue('3'), { timeout: 5000 })
    expect(window.localStorage.getItem(KEY)).toBe('3')
  })

  it('fetches the list once on mount and does not refetch on a selection change', async () => {
    let listCalls = 0
    server.use(http.get('/api/portfolios', () => {
      listCalls += 1
      return HttpResponse.json([
        { id: 1, name: 'Test Portfolio', description: '', currency: 'USD', assets: [] },
        { id: 2, name: 'Retirement Fund', description: '', currency: 'USD', assets: [] },
      ])
    }))
    const user = userEvent.setup()
    render(<App />)
    await waitFor(() => expect(screen.getByRole('combobox')).toHaveValue('1'))
    await user.selectOptions(screen.getByRole('combobox'), '2')
    await waitFor(() => expect(screen.getByRole('combobox')).toHaveValue('2'))
    expect(listCalls).toBe(1)
    expect(window.localStorage.getItem(KEY)).toBe('2')
  })

  it('keeps a portfolio created while the initial list request is held pending', async () => {
    let listCalls = 0
    let releaseInitial!: () => void
    const initial = new Promise<void>((resolve) => { releaseInitial = resolve })
    server.use(
      http.post('/api/portfolios', () => HttpResponse.json(
        { id: 3, name: 'Created', description: '', currency: 'USD', assets: [] },
        { status: 201 },
      )),
      http.get('/api/portfolios', async () => {
        listCalls += 1
        if (listCalls === 1) {
          await initial
          return HttpResponse.json([{ id: 1, name: 'Test Portfolio', description: '', currency: 'USD', assets: [] }])
        }
        return HttpResponse.json([
          { id: 1, name: 'Test Portfolio', description: '', currency: 'USD', assets: [] },
          { id: 3, name: 'Created', description: '', currency: 'USD', assets: [] },
        ])
      }),
    )
    const user = userEvent.setup()
    render(<App />)
    await user.click(await screen.findByRole('button', { name: 'New Portfolio' }))
    await user.type(screen.getByPlaceholderText(/Long-term Growth/), 'Created')
    await user.click(screen.getByRole('button', { name: 'Create Portfolio' }))

    await waitFor(() => expect(screen.getByRole('combobox')).toHaveValue('3'))
    releaseInitial()
    await waitFor(() => expect(listCalls).toBeGreaterThanOrEqual(2))
    await waitFor(() => expect(screen.getByRole('combobox')).toHaveValue('3'))
    expect(screen.getAllByText('Created').length).toBeGreaterThan(0)
    expect(window.localStorage.getItem(KEY)).toBe('3')
  })

  it('clears the stored key on delete and selects the first remaining portfolio', async () => {
    let deleted = false
    let deleteCalls = 0
    server.use(
      http.get('/api/portfolios', () => HttpResponse.json(deleted
        ? [{ id: 1, name: 'Test Portfolio', description: '', currency: 'USD', assets: [] }]
        : [
            { id: 1, name: 'Test Portfolio', description: '', currency: 'USD', assets: [] },
            { id: 2, name: 'Retirement Fund', description: '', currency: 'USD', assets: [] },
          ])),
      http.get('/api/portfolios/2', () => HttpResponse.json({
        id: 2, name: 'Retirement Fund', description: '', currency: 'USD', assets: [],
      })),
      http.delete('/api/portfolios/2', () => {
        deleted = true
        deleteCalls += 1
        return new HttpResponse(null, { status: 204 })
      }),
    )
    window.localStorage.setItem(KEY, '2')
    const user = userEvent.setup()
    render(<App />)
    await waitFor(() => expect(screen.getByRole('combobox')).toHaveValue('2'))
    await user.click(screen.getByRole('link', { name: 'Holdings & Tax lots' }))
    await user.click(await screen.findByRole('button', { name: /Delete Portfolio/ }))
    await user.click(await screen.findByRole('button', { name: 'Delete' }))
    await waitFor(() => expect(deleteCalls).toBe(1))

    await waitFor(() => expect(
      within(screen.getByRole('complementary')).getByRole('combobox'),
    ).toHaveValue('1'))
    expect(window.localStorage.getItem(KEY)).toBeNull()
  })

  it('discards a superseded list-fetch failure after a newer refetch succeeds', async () => {
    let listCalls = 0
    let releaseInitial!: (response: Response) => void
    const initial = new Promise<Response>((resolve) => { releaseInitial = resolve })
    server.use(
      http.post('/api/portfolios', () => HttpResponse.json(
        { id: 3, name: 'Created', description: '', currency: 'USD', assets: [] },
        { status: 201 },
      )),
      http.get('/api/portfolios', async () => {
        listCalls += 1
        if (listCalls === 1) return initial
        return HttpResponse.json([
          { id: 1, name: 'Test Portfolio', description: '', currency: 'USD', assets: [] },
          { id: 3, name: 'Created', description: '', currency: 'USD', assets: [] },
        ])
      }),
    )
    const user = userEvent.setup()
    render(<App />)
    await user.click(await screen.findByRole('button', { name: 'New Portfolio' }))
    await user.type(screen.getByPlaceholderText(/Long-term Growth/), 'Created')
    await user.click(screen.getByRole('button', { name: 'Create Portfolio' }))
    await waitFor(() => expect(listCalls).toBeGreaterThanOrEqual(2))
    await waitFor(() => expect(screen.getByRole('combobox')).toHaveValue('3'))

    releaseInitial(new HttpResponse(null, { status: 500 }))
    await new Promise((resolve) => setTimeout(resolve, 50))

    expect(screen.queryByText(/Failed to fetch portfolios/i)).not.toBeInTheDocument()
    expect(screen.getByRole('combobox')).toHaveValue('3')
    expect(window.localStorage.getItem(KEY)).toBe('3')
  })

  it('alerts the server provenance detail when delete is blocked by transaction provenance', async () => {
    const detail = 'Cannot delete Retirement Fund: 4 transaction(s) still list it as their provenance portfolio.'
    const expectedMessage = detail + ' (4 transactions)'
    const alert = vi.spyOn(window, 'alert').mockImplementation(() => {})
    let deleteCalls = 0
    server.use(
      http.get('/api/portfolios', () => HttpResponse.json([
        { id: 1, name: 'Test Portfolio', description: '', currency: 'USD', assets: [] },
        { id: 2, name: 'Retirement Fund', description: '', currency: 'USD', assets: [] },
      ])),
      http.get('/api/portfolios/2', () => HttpResponse.json({
        id: 2, name: 'Retirement Fund', description: '', currency: 'USD', assets: [],
      })),
      http.delete('/api/portfolios/2', () => {
        deleteCalls += 1
        return HttpResponse.json(
          { error: 'portfolio_provenance_references', detail, transactions: 4 },
          { status: 409 },
        )
      }),
    )
    window.localStorage.setItem(KEY, '2')
    const user = userEvent.setup()
    render(<App />)
    await waitFor(() => expect(screen.getByRole('combobox')).toHaveValue('2'))
    await user.click(screen.getByRole('link', { name: 'Holdings & Tax lots' }))
    await user.click(await screen.findByRole('button', { name: /Delete Portfolio/ }))
    await user.click(await screen.findByRole('button', { name: 'Delete' }))

    await waitFor(() => expect(alert).toHaveBeenCalledWith(expectedMessage))
    expect(deleteCalls).toBe(1)
    expect(
      within(screen.getByRole('complementary')).getByRole('combobox'),
    ).toHaveValue('2')
  })
})
