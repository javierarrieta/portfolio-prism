/**
 * Guarded browser-storage policy shared by the nav preference, the remembered
 * portfolio and the one-use sign-in return destination.
 *
 * Storage access can throw (Safari private mode, a blocked third-party origin),
 * and a preference store that is broken is a reason to forget the preference, not
 * a reason to fail rendering. The primitives therefore take a `() => Storage`
 * thunk so the `window.localStorage`/`window.sessionStorage` property getter itself
 * stays inside the try/catch -- passing the `Storage` object would evaluate the
 * getter before the guard and reintroduce the throw during the first render.
 */
export const NAV_COLLAPSED_KEY = 'portfolio-prism:nav-collapsed'
export const SELECTED_PORTFOLIO_KEY = 'portfolio-prism:selected-portfolio'

export function readStorage(getStorage: () => Storage, key: string): string | null {
  try { return getStorage().getItem(key) } catch { return null }
}

export function writeStorage(getStorage: () => Storage, key: string, value: string): void {
  try { getStorage().setItem(key, value) } catch { /* forgetting is survivable */ }
}

export function removeStorage(getStorage: () => Storage, key: string): void {
  try { getStorage().removeItem(key) } catch { /* already gone or unavailable */ }
}

export function parsePortfolioId(raw: string | null): number | null {
  if (raw === null || !/^[1-9]\d*$/.test(raw)) return null
  const id = Number(raw)
  return Number.isFinite(id) ? id : null
}

export function writeStoredPortfolioId(id: number): void {
  writeStorage(() => window.localStorage, SELECTED_PORTFOLIO_KEY, String(id))
}

export function removeStoredPortfolioId(): void {
  removeStorage(() => window.localStorage, SELECTED_PORTFOLIO_KEY)
}
