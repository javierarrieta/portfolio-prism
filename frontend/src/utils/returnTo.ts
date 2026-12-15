import { readStorage, removeStorage, writeStorage } from './storage'

export const RETURN_TO_KEY = 'portfolio-prism:return-to'

export function saveReturnTo(pathname: string, search: string): void {
  writeStorage(() => window.sessionStorage, RETURN_TO_KEY, pathname + search)
}

export function readReturnTo(): { pathname: string; search: string } | null {
  const raw = readStorage(() => window.sessionStorage, RETURN_TO_KEY)
  if (!raw || !raw.startsWith('/')) return null
  try {
    const url = new URL(raw, window.location.origin)
    if (url.origin !== window.location.origin) return null
    return { pathname: url.pathname, search: url.search }
  } catch {
    return null
  }
}

export function clearReturnTo(): void {
  removeStorage(() => window.sessionStorage, RETURN_TO_KEY)
}
