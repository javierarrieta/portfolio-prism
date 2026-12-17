import { describe, expect, it } from 'vitest'
import {
  DEFAULT_TAB, TAB_IDS, hrefForTab, normalizeBootUrl, readTab, searchWithTab,
} from '../../utils/urlState'

describe('tab vocabulary and URL helpers', () => {
  it('defines the nine ids with dashboard as the default', () => {
    expect(TAB_IDS).toEqual([
      'dashboard', 'portfolios', 'analytics', 'ledger', 'statement',
      'report', 'backup', 'staged', 'access',
    ])
    expect(DEFAULT_TAB).toBe('dashboard')
  })

  it('reads every valid id and falls back to dashboard for bad values', () => {
    for (const id of TAB_IDS) expect(readTab(`?tab=${id}`)).toBe(id)
    for (const bad of ['', '?tab=', '?tab=garbage', '?tab=Dashboard']) {
      expect(readTab(bad)).toBe('dashboard')
    }
    expect(readTab('?tab=report&tab=garbage')).toBe('report')
  })

  it('writes Dashboard as / and preserves other parameters', () => {
    expect(searchWithTab('', 'dashboard')).toBe('')
    expect(searchWithTab('?foo=1&tab=report', 'dashboard')).toBe('?foo=1')
    expect(searchWithTab('?foo=1', 'report')).toBe('?foo=1&tab=report')
    expect(hrefForTab('dashboard', '/', '?foo=1')).toBe('/?foo=1')
    expect(hrefForTab('statement', '/', '')).toBe('/?tab=statement')
  })

  it('canonicalizes the documented examples and auth_error combinations', () => {
    expect(normalizeBootUrl('?tab=dashboard')).toEqual({ search: '', tab: 'dashboard', authFailed: false })
    expect(normalizeBootUrl('?tab=garbage')).toEqual({ search: '', tab: 'dashboard', authFailed: false })
    expect(normalizeBootUrl('?tab=')).toEqual({ search: '', tab: 'dashboard', authFailed: false })
    expect(normalizeBootUrl('?tab=&tab=dashboard')).toEqual({ search: '', tab: 'dashboard', authFailed: false })
    expect(normalizeBootUrl('?tab=report&tab=garbage')).toEqual({ search: '?tab=report', tab: 'report', authFailed: false })
    expect(normalizeBootUrl('?tab=garbage&tab=report')).toEqual({ search: '', tab: 'dashboard', authFailed: false })
    expect(normalizeBootUrl('?tab=report&auth_error=auth_failed')).toEqual({ search: '?tab=report', tab: 'report', authFailed: true })
    expect(normalizeBootUrl('?tab=dashboard&auth_error=auth_failed')).toEqual({ search: '', tab: 'dashboard', authFailed: true })
    expect(normalizeBootUrl('?auth_error=something_else&tab=report')).toEqual({ search: '?auth_error=something_else&tab=report', tab: 'report', authFailed: false })
    expect(normalizeBootUrl('?auth_error=other&auth_error=auth_failed')).toEqual({ search: '?auth_error=other&auth_error=auth_failed', tab: 'dashboard', authFailed: false })
  })
})
