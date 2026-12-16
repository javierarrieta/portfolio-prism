# URL-Addressable Tabs and Remembered Portfolio Selection Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Put the active tab in the browser URL (`?tab=<id>`) and remember the selected portfolio in `localStorage`, with tab links surviving the sign-in redirect, so refreshing, bookmarking or sharing a tab keeps the user on the right page.

**Architecture:** Three new pure/client helper modules (`utils/urlState.ts`, `utils/storage.ts`, `utils/returnTo.ts`) own tab/URL rules, guarded storage access and the one-use sign-in return destination. `App.tsx` keeps private nav metadata built from `TAB_IDS`, uses one boot normaliser plus one `applyTab` history writer, and stores portfolio selection through one chokepoint with a request-generation ref for the list fetch. `apiFetch` saves the current path+search to `sessionStorage` before the 401 redirect. All changes are frontend-only.

**Tech Stack:** React 19 + TypeScript + Vite, Vitest/jsdom + MSW, Playwright-based e2e smokes, existing `frontend/` lint/typecheck scripts.

**Spec:** `docs/superpowers/specs/2026-12-15-tab-url-and-portfolio-state-design.md` (all 19 target items, phases A–D, and verification plan). Read Proposed Architecture and Detailed Implementation Plan before Task 1.

## Global Constraints

- Frontend-only: no backend auth, database, API or backup bundle changes; `/auth/login` and `/auth/callback` stay unchanged.
- Active tab URL is `?tab=<id>` on `/`, `dashboard` omitted; nine ids are `dashboard`, `portfolios`, `analytics`, `ledger`, `statement`, `report`, `backup`, `staged`, `access`.
- URL writes preserve unrelated query parameters semantically through `URLSearchParams`; use `window.location.pathname`, never hard-coded `/`; history writes pass `{}`; `popstate` never writes history.
- Portfolio key `portfolio-prism:selected-portfolio`, nav key `portfolio-prism:nav-collapsed`, return key `portfolio-prism:return-to`; storage access is guarded with try/catch and a `() => Storage` thunk.
- `isPlainLeftClick` is duplicated locally in `App.tsx` and names `BackupPanel.tsx:290-292`; do not add a shared util or edit `BackupPanel.tsx`.
- `NAV_META`/`NAV_ITEMS` stay private in `App.tsx`, built from `TAB_IDS` and an exhaustive `Record<TabId, ...>`; `isTabId` stays module-private.
- `readBootState` stays module-local in `App.tsx`; no extra boot-state object; no `setState` inside the mount effect; both initializer reads and effect are pure/idempotent under StrictMode.
- Do not add `storage` event sync, telemetry, TTL on the saved destination, history-depth cap, manual scroll restoration, `Number.isSafeInteger`, `expectedId`/conditional remove API, or a `/`-only return-path restriction.
- Run frontend gates from `frontend/`: `npm run typecheck`, `npm run lint`, `npx vitest run` (and `npm run build` at Phase D); no backend gates are required for this diff.

## Review Focus

Inputs/conditions the spec implies that no single task naturally exercises; each maps to a test in the owning task:

1. **Unknown/duplicate `tab` and unrelated query parameters** — a link with `?tab=garbage`, `?tab=report&tab=garbage` or `?foo=1&tab=report` must land on the right tab and preserve unrelated params; covered in Tasks 1 and 4.
2. **Saved return destination on an unusual same-origin path or with `auth_error`** — an abandoned sign-in followed by a later tab-less URL in the same tab can restore the old destination, and saved same-origin non-`/` paths are not constrained; accepted residual documented and tested in Task 6.
3. **Malformed or throwing storage** — stored `abc`/`007`, getter/property throws and unavailable storage must behave as no selection and never blank the page; covered in Tasks 2 and 5.
4. **Create/demo while the initial portfolio-list request is still in flight** — a late response must not drop the newly created portfolio from the rail or overwrite its key; covered in Task 5.
5. **Manually edited non-canonical history entry or stale anchor href before first rerender** — `popstate` resolves unknown tab to Dashboard without rewriting history; modified/middle click before first list rerender can carry a non-tab param; accepted residual, test technique pinned in Task 4.

---

### Task 1: Pure URL helper and test boot-state reset

**Files:**
- Create: `frontend/src/utils/urlState.ts`
- Create: `frontend/src/test/utils/urlState.test.ts`
- Modify: `frontend/src/test/setup.ts`

**Interfaces:**
- Produces: `TAB_IDS: readonly ['dashboard','portfolios','analytics','ledger','statement','report','backup','staged','access']`; `type TabId = (typeof TAB_IDS)[number]`; `DEFAULT_TAB: TabId`; `readTab(search: string): TabId`; `searchWithTab(search: string, tab: TabId): string`; `hrefForTab(tab: TabId, pathname: string, search: string): string`; `normalizeBootUrl(search: string): { search: string; tab: TabId; authFailed: boolean }`. `isTabId` is module-private.
- Produces: `test/setup.ts` resets history URL and `localStorage`/`sessionStorage` after each test.

- [ ] **Step 1: Write the failing URL helper tests**

Create `frontend/src/test/utils/urlState.test.ts`:

```ts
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
    for (const bad of ['', '?tab=', '?tab=garbage', '?tab=Dashboard', '?tab=report&tab=garbage']) {
      expect(readTab(bad)).toBe(bad === '?tab=report&tab=garbage' ? 'report' : 'dashboard')
    }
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
```

- [ ] **Step 2: Run the test and watch it fail**

Run: `cd frontend && npx vitest run src/test/utils/urlState.test.ts`
Expected: FAIL — cannot resolve `../../utils/urlState`.

- [ ] **Step 3: Implement `urlState.ts`**

Create `frontend/src/utils/urlState.ts`:

```ts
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
```

- [ ] **Step 4: Update test setup resets**

Modify `frontend/src/test/setup.ts` afterEach:

```ts
afterEach(() => {
  server.resetHandlers()
  window.history.replaceState({}, '', '/')
  try {
    window.localStorage.clear()
    window.sessionStorage.clear()
  } catch {
    // Environments without working storage still run the rest of the suite.
  }
})
```

- [ ] **Step 5: Run the URL tests and the affected existing suite**

Run: `cd frontend && npx vitest run src/test/utils/urlState.test.ts`
Expected: PASS (all tests in file pass).

- [ ] **Step 6: Commit**

```bash
git add frontend/src/utils/urlState.ts frontend/src/test/utils/urlState.test.ts frontend/src/test/setup.ts
git commit -m "feat(frontend): add tab URL helpers and test URL reset (#118)"
```

---

### Task 2: Guarded storage helper

**Files:**
- Create: `frontend/src/utils/storage.ts`
- Create: `frontend/src/test/utils/storage.test.ts`

**Interfaces:**
- Produces: `NAV_COLLAPSED_KEY`, `SELECTED_PORTFOLIO_KEY`; `readStorage(getStorage: () => Storage, key: string): string | null`; `writeStorage(getStorage: () => Storage, key: string, value: string): void`; `removeStorage(getStorage: () => Storage, key: string): void`; `parsePortfolioId(raw: string | null): number | null`; `writeStoredPortfolioId(id: number): void`; `removeStoredPortfolioId(): void`. No `readStoredPortfolioId`.

- [ ] **Step 1: Write failing storage tests**

Create `frontend/src/test/utils/storage.test.ts`:

```ts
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
```

- [ ] **Step 2: Run and watch it fail**

Run: `cd frontend && npx vitest run src/test/utils/storage.test.ts`
Expected: FAIL — cannot resolve `../../utils/storage`.

- [ ] **Step 3: Implement `storage.ts`**

Create `frontend/src/utils/storage.ts`:

```ts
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
```

- [ ] **Step 4: Run tests**

Run: `cd frontend && npx vitest run src/test/utils/storage.test.ts`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add frontend/src/utils/storage.ts frontend/src/test/utils/storage.test.ts
git commit -m "feat(frontend): add guarded storage helpers (#118)"
```

---

### Task 3: One-use sign-in return destination helper

**Files:**
- Create: `frontend/src/utils/returnTo.ts`
- Create: `frontend/src/test/utils/returnTo.test.ts`

**Interfaces:**
- Produces: `RETURN_TO_KEY`; `saveReturnTo(pathname: string, search: string): void`; `readReturnTo(): { pathname: string; search: string } | null`; `clearReturnTo(): void`.

- [ ] **Step 1: Write failing return-destination tests**

Create `frontend/src/test/utils/returnTo.test.ts`:

```ts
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
```

- [ ] **Step 2: Run and watch it fail**

Run: `cd frontend && npx vitest run src/test/utils/returnTo.test.ts`
Expected: FAIL — cannot resolve `../../utils/returnTo`.

- [ ] **Step 3: Implement `returnTo.ts`**

Create `frontend/src/utils/returnTo.ts`:

```ts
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
```

- [ ] **Step 4: Run tests**

Run: `cd frontend && npx vitest run src/test/utils/returnTo.test.ts`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add frontend/src/utils/returnTo.ts frontend/src/test/utils/returnTo.test.ts
git commit -m "feat(frontend): add sign-in return destination helper (#118)"
```

---

### Task 4: App shell tab URL, anchors, boot normalisation and CSS

**Files:**
- Modify: `frontend/src/App.tsx`
- Modify: `frontend/src/index.css`
- Modify: `frontend/src/test/components/NavRailCss.test.ts`
- Modify: `frontend/src/test/components/AppNavRail.test.tsx`
- Modify: `frontend/src/test/components/AppAuthError.test.tsx`
- Modify: `frontend/src/test/components/AppStatement.test.tsx`
- Modify: `frontend/e2e/statement.smoke.mjs`
- Create: `frontend/src/test/components/AppTabUrl.test.tsx`

**Interfaces:**
- Consumes: Task 1 helpers, Task 2 storage helpers (`NAV_COLLAPSED_KEY`, `readStorage`, `writeStorage`).
- Produces: local `NAV_META: Record<TabId, { label: string; Icon: LucideIcon }>` and private `NAV_ITEMS` built from `TAB_IDS`; local `isPlainLeftClick`; `readBootState(): { tab: TabId; effectivePathname: string; effectiveSearch: string; authFailed: boolean }`; `applyTab(tab: TabId, options: { push: boolean }): void`; `popstate` listener.

- [ ] **Step 1: Update App imports, nav metadata and storage wrappers**

Modify `frontend/src/App.tsx`:

```ts
import { useRef, useState, useEffect, ChangeEvent, FormEvent, useCallback } from 'react';
import { TAB_IDS, DEFAULT_TAB, type TabId, readTab, hrefForTab, normalizeBootUrl } from './utils/urlState';
import { NAV_COLLAPSED_KEY, readStorage, writeStorage } from './utils/storage';
```

Delete the local `DEFAULT_TAB` constant and the old `const NAV_ITEMS` array. Replace them with:

```ts
type NavMeta = { label: string; Icon: LucideIcon };

const NAV_META: Record<TabId, NavMeta> = {
  dashboard: { label: 'Dashboard', Icon: LayoutDashboard },
  portfolios: { label: 'Holdings & Tax lots', Icon: Briefcase },
  analytics: { label: 'Risk & Correlation', Icon: BarChart3 },
  ledger: { label: 'Transaction Ledger', Icon: History },
  statement: { label: 'Printable Statement', Icon: Printer },
  report: { label: 'Tax Report', Icon: Receipt },
  backup: { label: 'Backup', Icon: FolderSync },
  staged: { label: 'Agent staging', Icon: Bot },
  access: { label: 'Access tokens', Icon: KeyRound },
};

const NAV_ITEMS = TAB_IDS.map((id) => ({ id, ...NAV_META[id] }));
```

Replace the local `NAV_COLLAPSED_KEY`, `readNavCollapsed` and `writeNavCollapsed` definitions with:

```ts
const readNavCollapsed = (): boolean =>
  readStorage(() => window.localStorage, NAV_COLLAPSED_KEY) === 'true';

const writeNavCollapsed = (collapsed: boolean): void => {
  writeStorage(() => window.localStorage, NAV_COLLAPSED_KEY, String(collapsed));
};
```

Add module-local pure boot state and click predicate before `export default function App()`:

```ts
type BootState = {
  tab: TabId;
  effectivePathname: string;
  effectiveSearch: string;
  authFailed: boolean;
};

function readBootState(): BootState {
  const pathname = window.location.pathname;
  const search = window.location.search;
  const normalized = normalizeBootUrl(search);
  return {
    tab: normalized.tab,
    effectivePathname: pathname,
    effectiveSearch: normalized.search,
    authFailed: normalized.authFailed,
  };
}

function isPlainLeftClick(event: {
  button: number; metaKey: boolean; ctrlKey: boolean; shiftKey: boolean; altKey: boolean;
}): boolean {
  return event.button === 0 && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey;
}
```

- [ ] **Step 2: Replace app shell state initializers, tab changers and auth_error effect**

In `App.tsx`, replace `useState(DEFAULT_TAB)` with:

```ts
const [activeTab, setActiveTab] = useState<TabId>(() => readBootState().tab);
```

Replace the `authFailed` initializer body with:

```ts
const [authFailed] = useState(() => readBootState().authFailed);
```

Delete `selectTab` and `activateNavItem` and add:

```ts
const applyTab = useCallback((tab: TabId, options: { push: boolean }) => {
  setActiveTab(tab);
  setSellPnl(null);
  if (options.push && tab !== activeTab) {
    history.pushState({}, '', hrefForTab(tab, window.location.pathname, window.location.search));
  }
}, [activeTab]);

useEffect(() => {
  const onPopState = () => applyTab(readTab(window.location.search), { push: false });
  window.addEventListener('popstate', onPopState);
  return () => window.removeEventListener('popstate', onPopState);
}, [applyTab]);
```

Replace the existing mount effect that strips `auth_error` (current `App.tsx:664-673`) with:

```ts
useEffect(() => {
  const boot = readBootState();
  const canonical = `${boot.effectivePathname}${boot.effectiveSearch}`;
  const current = `${window.location.pathname}${window.location.search}`;
  if (canonical !== current) window.history.replaceState({}, '', canonical);
}, []);
```

- [ ] **Step 3: Replace nav render with anchors and update comments/CSS**

Replace the `<li ... role="button" ...>` loop in `App.tsx` with:

```tsx
{NAV_ITEMS.map(({ id, label, Icon }) => (
  <li key={id}>
    <a
      className="nav-item"
      href={hrefForTab(id, window.location.pathname, window.location.search)}
      aria-current={id === activeTab ? 'page' : undefined}
      title={label}
      onClick={(event) => {
        if (!isPlainLeftClick(event)) return;
        event.preventDefault();
        applyTab(id, { push: true });
      }}
    >
      <Icon size={18} />
      <span className="nav-label">{label}</span>
    </a>
  </li>
))}
```

Update stale `role="button"`/keyboard-handler comments in `App.tsx` (`NAV_ITEMS` docstring `54-59`, `234-235`, `726-732`) to describe anchor links and `aria-current`.

In `frontend/src/index.css`:

```css
.nav-item:hover, .nav-item[aria-current="page"] {
  background: rgba(255, 255, 255, 0.05);
  color: var(--text-primary);
  filter: none;
}

.nav-item[aria-current="page"] {
  background: var(--color-primary-glow);
  color: var(--color-primary);
  border: 1px solid rgba(99, 102, 241, 0.2);
}
```

Update the `role="button"`/`tabIndex 0` comment near `.nav-item:focus-visible` to describe anchor links; do not edit the four raw comment strings pinned by `NavRailCss.test.ts` (`1424px of container`, `at most 1254px`, `a 1454px grid`, `1634px viewport`).

- [ ] **Step 4: Add CSS and navigation/config tests**

Add to `NavRailCss.test.ts`:

```ts
it('styles the active anchor through aria-current and neutralizes global hover brightening', () => {
  expect(ruleBody('.nav-item[aria-current="page"]')).toMatch(/var\(--color-primary-glow\)/);
  expect(ruleBody('.nav-item:hover, .nav-item[aria-current="page"]')).toMatch(/filter:\s*none/);
});
```

Update `AppNavRail.test.tsx`:
- Change `getByRole('button', { name: label })` for nav items to `getByRole('link', { name: label })`.
- Assert hrefs (`Dashboard` → `/`, `Report` → `/?tab=report`) and `aria-current="page"` on active link / absent on inactive.
- Replace `toHaveClass('active')` assertions with `aria-current="page"` assertions.
- Replace the Enter/Space keyboard assertion with native anchor Enter activation (`await user.keyboard('{Enter}')` on focused link; assert link activation via URL/aria-current), removing Space expectation.

Extend `AppAuthError.test.tsx` with:

```ts
it('strips auth_error while keeping the tab canonicalized', async () => {
  window.history.replaceState({}, '', '/?tab=report&auth_error=auth_failed')
  render(<App />)
  expect(await screen.findByText(/Sign-in failed/i)).toBeInTheDocument()
  expect(window.location.search).toBe('?tab=report')
})

it('normalizes a dashboard tab alongside failed sign-in', async () => {
  window.history.replaceState({}, '', '/?auth_error=auth_failed&tab=dashboard')
  render(<App />)
  expect(await screen.findByText(/Sign-in failed/i)).toBeInTheDocument()
  expect(window.location.search).toBe('')
})
```

Create `frontend/src/test/components/AppTabUrl.test.tsx`:

```tsx
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import App from '../../App'

describe('tab URL navigation', () => {
  beforeEach(() => window.history.replaceState({}, '', '/'))
  afterEach(() => { cleanup(); vi.restoreAllMocks() })

  it('opens a deep-linked tab and canonicalizes unknown/dashboard values', async () => {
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
  })
})
```

Use a fresh `window.history.replaceState({}, '', '/')` before each test (add `beforeEach` in the test file) and unmount between renders with `cleanup` imported from `@testing-library/react`. Include tests for:
- clicking a tab updates URL and pushes one entry (compare `history.length` before/after);
- clicking active tab adds no entry;
- modified/middle click URL/search and history length unchanged (`fireEvent.click(link, { ctrlKey: true })`, `{ button: 1 }`);
- `popstate` via `replaceState`/`pushState` + `new PopStateEvent('popstate')` switches tab and clears an open sell P&L modal (open modal by navigating Ledger and clicking a sell row using existing handlers).

Add a comment update to `e2e/statement.smoke.mjs:114` (`role="button"` → anchors) and `AppStatement.test.tsx:15-18` (`<li role="button" tabIndex={0}>` → `<a>` markup).

- [ ] **Step 5: Run typecheck, lint and the tab tests**

Run:
```bash
cd frontend && npm run typecheck && npm run lint && npx vitest run src/test/components/AppNavRail.test.tsx src/test/components/AppAuthError.test.tsx src/test/components/AppTabUrl.test.tsx src/test/components/NavRailCss.test.ts
```
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add frontend/src/App.tsx frontend/src/index.css frontend/src/test/components/NavRailCss.test.ts frontend/src/test/components/AppNavRail.test.tsx frontend/src/test/components/AppAuthError.test.tsx frontend/src/test/components/AppTabUrl.test.tsx frontend/src/test/components/AppStatement.test.tsx frontend/e2e/statement.smoke.mjs
git commit -m "feat(frontend): sync tab navigation with URL and anchors (#118)"
```

---

### Task 5: Portfolio selection persistence, validation and delete/create refetch

**Files:**
- Modify: `frontend/src/App.tsx`
- Modify: `frontend/src/test/components/AppAssetDelete.test.tsx`
- Create: `frontend/src/test/components/AppPortfolioSelect.test.tsx`

**Interfaces:**
- Consumes: Task 2 `readStorage`, `parsePortfolioId`, `writeStoredPortfolioId`, `removeStoredPortfolioId`, `SELECTED_PORTFOLIO_KEY`.
- Produces: `selectionRef`, `requestGenRef`, stable `fetchPortfolios`, `selectPortfolio`, updated create/demo/delete flows.

- [ ] **Step 1: Write failing portfolio selection tests**

Create `AppPortfolioSelect.test.tsx` covering:
- stored id `2` selects `Retirement Fund` after list load;
- stale id `999` (stored before render) triggers zero requests to `/api/portfolios/999` and removes key, selecting first portfolio;
- malformed stored value (`'abc'` or `'007'`) is removed on successful list load;
- failed `/api/portfolios` keeps stored id untouched;
- list is fetched once on mount and not refetched on a rail selection change;
- create while the initial list request is held pending preserves the created portfolio in rail/header/pane (override POST to id 3 and use a stateful list handler that includes id 3 after create; release held initial response);
- delete clears key and selects first remaining (or none).

Use MSW overrides like `AppAssetDelete.test.tsx`, e.g.:

```tsx
it('uses the stored portfolio and clears a stale one without requesting it', async () => {
  const seen: string[] = []
  server.use(
    http.get('/api/portfolios/:id/performance', ({ params }) => {
      seen.push(String(params.id))
      return HttpResponse.json({ portfolio_id: 1, dates: [], values: [], returns: [] })
    }),
  )
  window.localStorage.setItem('portfolio-prism:selected-portfolio', '2')
  render(<App />)
  await waitFor(() => expect(screen.getByRole('combobox')).toHaveValue('2'))
  expect(window.localStorage.getItem('portfolio-prism:selected-portfolio')).toBe('2')
})
```

- [ ] **Step 2: Run and watch tests fail**

Run: `cd frontend && npx vitest run src/test/components/AppPortfolioSelect.test.tsx`
Expected: FAIL — selection uses first portfolio / no key persistence.

- [ ] **Step 3: Implement selection state machine in `App.tsx`**

Add `useRef` state near existing refs:

```ts
const selectionRef = useRef<number | null>(null);
const requestGenRef = useRef(0);
```

Replace `fetchPortfolios` (current `useCallback(..., [selectedId])`) with:

```ts
const fetchPortfolios = useCallback(async () => {
  const gen = ++requestGenRef.current;
  try {
    setLoading(true);
    const res = await apiFetch(`${API_BASE}/portfolios/`);
    if (!res.ok) throw new Error('Failed to fetch portfolios');
    const data = await res.json();
    if (gen !== requestGenRef.current) return;
    setPortfolios(prev => mergeLoadedAssets(prev, data));
    if (selectionRef.current === null) {
      const raw = readStorage(() => window.localStorage, SELECTED_PORTFOLIO_KEY);
      const storedId = parsePortfolioId(raw);
      const storedPresent = storedId !== null && data.some((p: Portfolio) => p.id === storedId);
      if (storedPresent) {
        selectionRef.current = storedId;
        setSelectedId(storedId);
      } else if (data.length > 0) {
        selectionRef.current = data[0].id;
        setSelectedId(data[0].id);
      }
      if (raw !== null && !storedPresent) removeStoredPortfolioId();
    }
    setLoading(false);
  } catch (err) {
    setError(err instanceof Error ? err.message : String(err));
    setLoading(false);
  }
}, []);

const selectPortfolio = useCallback((id: number) => {
  selectionRef.current = id;
  setSelectedId(id);
  writeStoredPortfolioId(id);
}, []);
```

Replace rail select handler with `selectPortfolio(parseInt(e.target.value))`.

Update create success:

```ts
setPortfolios(prev => [...prev.filter(p => p.id !== newP.id), newP]);
selectPortfolio(newP.id);
setNewPortfolioName('');
setNewPortfolioDesc('');
setNewPortfolioCurrency('USD');
setShowNewPortfolioModal(false);
await fetchPortfolios();
setLoading(false);
```

Update demo end:

```ts
setPortfolios(prev => [...prev.filter(existing => existing.id !== p.id), p]);
selectPortfolio(p.id);
await fetchPortfolios();
```

Update successful delete path (after existing 409 early return and `res.ok` check):

```ts
removeStoredPortfolioId();
selectionRef.current = null;
setSelectedId(null);
await fetchPortfolios();
setLoading(false);
```

Remove stale comments claiming `fetchPortfolios` re-runs on every selection switch (e.g. App.tsx comment in fetchPortfolios and `App.tsx:160-169` if it references it); keep detail/report effects unchanged.

- [ ] **Step 4: Update `AppAssetDelete.test.tsx` race case**

In Phase B role query changes: change `findByRole('button', { name: HOLDINGS_TAB })` at `:120` and `:167` to `link`.

Replace the first race case (`:76-140`) with a create-portfolio select-then-refetch test:

```ts
it('keeps the late list response from erasing transaction rows after create refetch', async () => {
  let releaseList!: () => void
  const held = new Promise<void>((resolve) => { releaseList = resolve })
  let listCalls = 0
  let releaseRefetch = false
  const asked: string[] = []
  const deleted: string[] = []
  vi.stubGlobal('alert', vi.fn())
  vi.stubGlobal('confirm', vi.fn((message: string) => { asked.push(message); return true }))
  server.use(
    http.post('/api/portfolios', () => HttpResponse.json({ id: 3, name: 'Created', description: '', currency: 'USD', assets: [] }, { status: 201 })),
    http.get('/api/portfolios', async () => {
      listCalls += 1
      if (listCalls > 1) {
        await held
        releaseRefetch = true
        return HttpResponse.json([{ ...portfolioWith([]), id: 3 }])
      }
      return HttpResponse.json([portfolioWith([])])
    }),
    http.get('/api/portfolios/:id', ({ params }) => HttpResponse.json(
      Number(params.id) === 3 ? { ...portfolioWith([11, 12, 13]), id: 3 } : portfolioWith([11, 12, 13]),
    )),
    http.get('/api/portfolios/:id/tax-summary', () => HttpResponse.json(TAX_SUMMARY)),
    http.delete('/api/assets/:id', async ({ request }) => {
      deleted.push(await request.text())
      return new HttpResponse(null, { status: 204 })
    }),
  )
  const user = userEvent.setup()
  render(<App />)
  await user.click(await screen.findByRole('button', { name: 'New Portfolio' }))
  await user.type(screen.getByPlaceholderText(/Long-term Growth/), 'Created')
  await user.click(screen.getByRole('button', { name: 'Create Portfolio' }))
  await waitFor(() => expect(listCalls).toBeGreaterThanOrEqual(2))
  const trash = await screen.findByTitle('Delete Asset')
  releaseList()
  await waitFor(() => expect(releaseRefetch).toBe(true))
  await new Promise((resolve) => setTimeout(resolve, 50))
  await user.click(trash)
  expect(asked[0]).toContain('shows 3 transactions for AAPL.')
  expect(JSON.parse(deleted[0])).toEqual({ transaction_ids: [11, 12, 13] })
})
```

(The modal's labels are unassociated `<label>` elements in the current tree; the input selector uses the existing placeholder `/Long-term Growth/`, and the submit button is `Create Portfolio`.)

- [ ] **Step 5: Run typecheck/lint and selection tests**

Run:
```bash
cd frontend && npm run typecheck && npm run lint && npx vitest run src/test/components/AppPortfolioSelect.test.tsx src/test/components/AppAssetDelete.test.tsx
```
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add frontend/src/App.tsx frontend/src/test/components/AppPortfolioSelect.test.tsx frontend/src/test/components/AppAssetDelete.test.tsx
git commit -m "feat(frontend): remember selected portfolio with validation (#118)"
```

---

### Task 6: Sign-in return destination wiring

**Files:**
- Modify: `frontend/src/utils/apiFetch.ts`
- Modify: `frontend/src/App.tsx`
- Modify: `frontend/src/test/utils/apiFetch.test.ts`
- Modify: `frontend/src/test/components/AppAuthError.test.tsx`
- Modify: `frontend/src/test/components/AppTabUrl.test.tsx`

**Interfaces:**
- Consumes: Task 3 `readReturnTo`, `clearReturnTo`, `saveReturnTo`; Task 4 `readBootState`; Task 1 `normalizeBootUrl`.
- Produces: 401 stash and boot restore/clear behavior.

- [ ] **Step 1: Extend `apiFetch.ts`**

Import `saveReturnTo` and in the 401 branch:

```ts
if (response.status === 401) {
  saveReturnTo(window.location.pathname, window.location.search);
  window.location.assign('/auth/login');
}
```

- [ ] **Step 2: Extend `readBootState` and mount effect in `App.tsx`**

Update imports from `./utils/returnTo` (`readReturnTo`, `clearReturnTo`) — in Phase B these are added in Phase D only. Replace `readBootState` with:

```ts
function readBootState(): BootState {
  const pathname = window.location.pathname;
  const search = window.location.search;
  const params = new URLSearchParams(search);
  const arrivalAuthFailed = params.get('auth_error') === 'auth_failed';
  const saved = !arrivalAuthFailed && !params.has('tab') ? readReturnTo() : null;
  const normalized = normalizeBootUrl(saved ? saved.search : search);
  return {
    tab: normalized.tab,
    effectivePathname: saved ? saved.pathname : pathname,
    effectiveSearch: normalized.search,
    authFailed: normalized.authFailed,
  };
}
```

Update mount effect:

```ts
useEffect(() => {
  const boot = readBootState();
  clearReturnTo();
  const canonical = `${boot.effectivePathname}${boot.effectiveSearch}`;
  const current = `${window.location.pathname}${window.location.search}`;
  if (canonical !== current) window.history.replaceState({}, '', canonical);
}, []);
```

- [ ] **Step 3: Update `apiFetch.test.ts` and add return tests**

In `apiFetch.test.ts`, replace each `{ ...window.location, assign }` mock with explicit:

```ts
vi.spyOn(window, 'location', 'get').mockReturnValue({
  ...window.location,
  pathname: '/?tab=statement',
  search: '?tab=statement',
  assign,
} as Location)
```

Add tests:

```ts
it('saves the current path and search to sessionStorage before redirecting on 401', async () => {
  const order: string[] = []
  const originalSetItem = Storage.prototype.setItem
  vi.spyOn(Storage.prototype, 'setItem').mockImplementation(function (this: Storage, key: string, value: string) {
    if (key === 'portfolio-prism:return-to') order.push('save')
    return originalSetItem.call(this, key, value)
  })
  const assign = vi.fn(() => order.push('assign'))
  vi.spyOn(window, 'location', 'get').mockReturnValue({
    ...window.location, pathname: '/', search: '?tab=statement', assign,
  } as Location)
  vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response('{"error":"unauthenticated"}', { status: 401 })))
  await apiFetch('/api/portfolios/')
  expect(order).toEqual(['save', 'assign'])
})

it('does not save a destination on non-401 responses', async () => {
  const set = vi.spyOn(Storage.prototype, 'setItem')
  vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response('[]', { status: 200 })))
  await apiFetch('/api/portfolios/')
  expect(set).not.toHaveBeenCalled()
})

it('still redirects when sessionStorage.setItem throws', async () => {
  vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('blocked') })
  const assign = vi.fn()
  vi.spyOn(window, 'location', 'get').mockReturnValue({
    ...window.location, pathname: '/', search: '', assign,
  } as Location)
  vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response('', { status: 401 })))
  await apiFetch('/api/portfolios/')
  expect(assign).toHaveBeenCalledWith('/auth/login')
})
```

Add AppAuthError test that a saved destination is cleared on failed sign-in:

```ts
it('clears a saved return destination on a failed sign-in', async () => {
  window.sessionStorage.setItem('portfolio-prism:return-to', '/?tab=report')
  window.history.replaceState({}, '', '/?auth_error=auth_failed')
  render(<App />)
  expect(await screen.findByText(/Sign-in failed/i)).toBeInTheDocument()
  expect(window.sessionStorage.getItem('portfolio-prism:return-to')).toBeNull()
})
```

Add AppTabUrl tests: saved destination restored when arrival has no tab; arrival with `?tab=`/`tab` clears stale saved destination without applying; saved destination replaces effective URL (arrival `?foo=1` not merged); failed sign-in clears key.

- [ ] **Step 4: Run full frontend gates**

Run:
```bash
cd frontend && npm run typecheck && npm run lint && npx vitest run && npm run build
```
Expected: PASS for all.

- [ ] **Step 5: Commit**

```bash
git add frontend/src/utils/apiFetch.ts frontend/src/App.tsx frontend/src/test/utils/apiFetch.test.ts frontend/src/test/components/AppAuthError.test.tsx frontend/src/test/components/AppTabUrl.test.tsx
git commit -m "feat(frontend): restore tab after sign-in via sessionStorage (#118)"
```

---

### Self-Review Notes

- **Spec coverage:** All 19 target items and phases map across Tasks 1–6 (URL helper/vocab, storage helper, return destination, App tab/anchor/boot, CSS/NavRailCss/AppNavRail/comments, portfolio selection/AppAssetDelete, sign-in wiring/apiFetch); no backend files are in the target list.
- **Placeholder scan:** Each step names exact files, symbols, tests and commands; no TBDs. The Task 5 create-modal selectors use the existing rendered labels/placeholder (`New Portfolio`, placeholder `/Long-term Growth/`, submit `Create Portfolio`) in `App.tsx`; `AppTabUrl` uses `cleanup`/`history.replaceState` in `beforeEach`/`afterEach` rather than undefined helpers.
- **Type consistency:** `TabId`/`TAB_IDS`/`DEFAULT_TAB`/`readTab`/`hrefForTab`/`normalizeBootUrl` are defined in Task 1 and reused unchanged; storage exports `parsePortfolioId`, `writeStoredPortfolioId`, `removeStoredPortfolioId`, `readStorage`, `writeStorage`, keys; no `readStoredPortfolioId` exists; `returnTo` exports `saveReturnTo`, `readReturnTo`, `clearReturnTo`, `RETURN_TO_KEY`. `NAV_META`/`NAV_ITEMS` stay private in `App.tsx`; `isPlainLeftClick` is duplicated locally; `isTabId` stays private.
- **Review Focus mapping:** Task 1 pins canonical/duplicate/unrelated query cases; Task 2/5 pins malformed/throwing storage; Task 4 pins stale href/middle-click residual and popstate technique; Task 5 pins pending-list create race; Task 6 pins return destination edge (non-`/`/saved auth_error/abandoned sign-in) via tests and Risks documentation.

---
*Plan created with writing-plans.*
