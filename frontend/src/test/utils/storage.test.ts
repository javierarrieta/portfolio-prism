import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  NAV_COLLAPSED_KEY, SELECTED_PORTFOLIO_KEY, parsePortfolioId, readStorage,
  removeStorage, removeStoredPortfolioId, writeStorage, writeStoredPortfolioId,
} from '../../utils/storage'

describe('guarded storage primitives', () => {
  afterEach(() => {
    vi.restoreAllMocks()
    window.localStorage.clear()
    window.sessionStorage.clear()
  })

  it('reads, writes and removes through a storage thunk for both storages', () => {
    writeStorage(() => window.localStorage, NAV_COLLAPSED_KEY, 'true')
    expect(readStorage(() => window.localStorage, NAV_COLLAPSED_KEY)).toBe('true')
    removeStorage(() => window.localStorage, NAV_COLLAPSED_KEY)
    expect(readStorage(() => window.localStorage, NAV_COLLAPSED_KEY)).toBeNull()
    writeStorage(() => window.sessionStorage, 'k', 'v')
    expect(readStorage(() => window.sessionStorage, 'k')).toBe('v')
    removeStorage(() => window.sessionStorage, 'k')
  })

  it('parses only strict positive base-10 integers', () => {
    expect(parsePortfolioId('42')).toBe(42)
    for (const raw of [null, '', '0', '007', '-1', '1.5', '+1', ' 1', '1 ', 'abc', 'NaN']) {
      expect(parsePortfolioId(raw)).toBeNull()
    }
  })

  it('stores and removes the selected portfolio key', () => {
    writeStoredPortfolioId(7)
    expect(window.localStorage.getItem(SELECTED_PORTFOLIO_KEY)).toBe('7')
    removeStoredPortfolioId()
    expect(window.localStorage.getItem(SELECTED_PORTFOLIO_KEY)).toBeNull()
  })

  it('returns null and no-ops when storage operations throw', () => {
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => { throw new Error('denied') })
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('denied') })
    vi.spyOn(Storage.prototype, 'removeItem').mockImplementation(() => { throw new Error('denied') })
    expect(readStorage(() => window.localStorage, 'k')).toBeNull()
    expect(() => writeStorage(() => window.sessionStorage, 'k', 'v')).not.toThrow()
    expect(() => removeStorage(() => window.localStorage, 'k')).not.toThrow()
  })

  it('survives a throwing storage getter', () => {
    const local = Object.getOwnPropertyDescriptor(window, 'localStorage')
    const session = Object.getOwnPropertyDescriptor(window, 'sessionStorage')
    Object.defineProperty(window, 'localStorage', { configurable: true, get() { throw new Error('blocked') } })
    Object.defineProperty(window, 'sessionStorage', { configurable: true, get() { throw new Error('blocked') } })
    try {
      expect(readStorage(() => window.localStorage, 'k')).toBeNull()
      expect(() => writeStorage(() => window.sessionStorage, 'k', 'v')).not.toThrow()
      expect(() => removeStorage(() => window.localStorage, 'k')).not.toThrow()
    } finally {
      if (local) Object.defineProperty(window, 'localStorage', local)
      if (session) Object.defineProperty(window, 'sessionStorage', session)
    }
  })
})
