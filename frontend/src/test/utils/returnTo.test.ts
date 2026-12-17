import { afterEach, describe, expect, it, vi } from 'vitest'
import { RETURN_TO_KEY, clearReturnTo, readReturnTo, saveReturnTo } from '../../utils/returnTo'

describe('saved sign-in return destination', () => {
  afterEach(() => {
    vi.restoreAllMocks()
    window.sessionStorage.clear()
  })

  it('saves, reads without removing, and clears once', () => {
    saveReturnTo('/', '?tab=statement')
    expect(window.sessionStorage.getItem(RETURN_TO_KEY)).toBe('/?tab=statement')
    expect(readReturnTo()).toEqual({ pathname: '/', search: '?tab=statement' })
    expect(window.sessionStorage.getItem(RETURN_TO_KEY)).toBe('/?tab=statement')
    expect(readReturnTo()).toEqual({ pathname: '/', search: '?tab=statement' })
    clearReturnTo()
    expect(readReturnTo()).toBeNull()
    clearReturnTo()
  })

  it('accepts a bare pathname with empty search', () => {
    saveReturnTo('/', '')
    expect(readReturnTo()).toEqual({ pathname: '/', search: '' })
  })

  it('rejects empty, non-root-relative, protocol-relative and foreign-origin values', () => {
    for (const raw of ['', 'not-a-path', '//evil.example/x', 'https://evil.example/x', 'https://example.com/x']) {
      window.sessionStorage.setItem(RETURN_TO_KEY, raw)
      expect(readReturnTo(), raw).toBeNull()
    }
  })

  it('tolerates throwing sessionStorage operations and getter', () => {
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('denied') })
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => { throw new Error('denied') })
    expect(() => saveReturnTo('/', '?tab=report')).not.toThrow()
    expect(readReturnTo()).toBeNull()
    vi.restoreAllMocks()
    const desc = Object.getOwnPropertyDescriptor(window, 'sessionStorage')
    Object.defineProperty(window, 'sessionStorage', { configurable: true, get() { throw new Error('blocked') } })
    try {
      expect(() => saveReturnTo('/', '?tab=report')).not.toThrow()
      expect(readReturnTo()).toBeNull()
      expect(() => clearReturnTo()).not.toThrow()
    } finally {
      if (desc) Object.defineProperty(window, 'sessionStorage', desc)
    }
  })
})
