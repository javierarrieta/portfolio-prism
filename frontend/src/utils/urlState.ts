export const TAB_IDS = [
  'dashboard', 'portfolios', 'analytics', 'ledger', 'statement',
  'report', 'backup', 'staged', 'access',
] as const

export type TabId = (typeof TAB_IDS)[number]
export const DEFAULT_TAB: TabId = TAB_IDS[0]

const VALID_TABS = new Set<string>(TAB_IDS)
function isTabId(value: string): value is TabId {
  return VALID_TABS.has(value)
}

export function readTab(search: string): TabId {
  const raw = new URLSearchParams(search).get('tab')
  return raw !== null && raw !== '' && isTabId(raw) ? raw : DEFAULT_TAB
}

export function searchWithTab(search: string, tab: TabId): string {
  const params = new URLSearchParams(search)
  params.delete('tab')
  if (tab !== DEFAULT_TAB) params.set('tab', tab)
  const query = params.toString()
  return query ? `?${query}` : ''
}

export function hrefForTab(tab: TabId, pathname: string, search: string): string {
  return `${pathname}${searchWithTab(search, tab)}`
}

export function normalizeBootUrl(search: string): { search: string; tab: TabId; authFailed: boolean } {
  const params = new URLSearchParams(search)
  const authFailed = params.get('auth_error') === 'auth_failed'
  if (authFailed) params.delete('auth_error')
  const clean = params.toString()
  const tab = readTab(clean)
  const canonicalParams = new URLSearchParams(clean)
  canonicalParams.delete('tab')
  if (tab !== DEFAULT_TAB && isTabId(tab)) canonicalParams.set('tab', tab)
  const query = canonicalParams.toString()
  return { search: query ? `?${query}` : '', tab, authFailed }
}
