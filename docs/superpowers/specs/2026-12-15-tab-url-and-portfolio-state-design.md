# URL-Addressable Tabs and Remembered Portfolio Selection

*   **Author:** Javier Arrieta
*   **Status:** Proposed
*   **Date:** 2026-12-15
*   **Issue:** [javierarrieta/portfolio-prism#118](https://github.com/javierarrieta/portfolio-prism/issues/118)

--------------------------------------------------------------------------------

## Overview

The app keeps two pieces of navigation state only in memory: the active tab and the selected
portfolio. A refresh throws both away. The tab resets to Dashboard, and the portfolio resets to
the first one in the list. Tabs cannot be bookmarked, linked or reached with the browser's Back
button because moving between tabs never changes the URL.

This design puts the active tab in the page URL (`/?tab=<id>`, with `dashboard` omitted when it
is the default) and remembers the selected portfolio in `localStorage`. The URL is the only place
tab state lives; the stored portfolio is a per-browser preference. A link opened in another
browser therefore opens the right tab with that browser's remembered or first portfolio. The
tab URL must also survive the sign-in round trip when the session is missing or expired, using a
one-use `sessionStorage` saved return destination.

The active tab is one entry of `NAV_ITEMS` in `frontend/src/App.tsx`. Moving between tabs adds
browser history entries so Back and Forward step through visited tabs. The feature is
frontend-only: no database schema, API payload, backup bundle or backend authentication change.

## Problem Statement

Two everyday actions lose the user's place:

1. **Refresh or a new tab forgets the page and the portfolio.** `activeTab` starts at the
   `DEFAULT_TAB` constant on every mount, and `selectedId` starts as `null` before
   `fetchPortfolios` selects the first portfolio in the list. A user working on the Printable
   Statement for their second portfolio is returned to Dashboard with the first portfolio after
   a reload.
2. **No view has an address.** The only write to the app's own URL/query today is the mount
   effect that strips `?auth_error=auth_failed`. The tab list renders in a collapsible sidebar
   (the "nav rail"), whose collapse state is already remembered under
   `portfolio-prism:nav-collapsed` with exact `'true'` parsing; its items are `<li role="button">`
   elements with click and keyboard handlers, not links. Nothing in the URL identifies a tab, so
   the address bar cannot be copied or bookmarked to return to a specific page.

The sign-in round trip makes the second problem worse. The frontend loads as a static single
page, calls the API, gets a 401 when the session is absent or expired (the session lifetime is
eight hours), and `apiFetch` redirects to `/auth/login` with no return target. The backend then
redirects to `/` after a successful login. A tab link opened with no valid session therefore
lands on Dashboard even if the URL had a tab in it.

## Goals

*   Refresh keeps the active tab and the selected portfolio, and copying the URL reproduces the tab
    in another browser (with that browser's remembered or first portfolio).
*   Tabs are reachable with Back and Forward; invalid or non-canonical tab values settle on
    Dashboard, and clicking the already active tab does not add a history entry.
*   Nav rail items are real links with an accessible active state; URL writes preserve unrelated
    query parameters.
*   A tab link opened with a missing or expired session lands on that tab after sign-in, and a
    failed sign-in clears the saved destination.
*   Malformed, stale, unreadable or throwing storage never prevents rendering or issues requests
    for an unconfirmed portfolio; account-level tabs work without a portfolio.
*   Existing behaviour is preserved: changing tabs closes the sell P&L modal, sign-out lands on
    `/` with no tab, history state writes use `{}` (an entry this app never wrote reports `null`;
    no code reads `event.state`), and no backend authentication, database or API contract changes.

## Non-Goals

*   Putting the portfolio id or report controls (`reportWindow`, `reportKinds`, strategy,
    threshold) in the URL as a share link. The URL helper preserves unrelated parameters so
    this can be added later.
*   Server-side per-user preference storage and cross-device sync.
*   Cross-window live sync of the selected portfolio through `storage` events. A reload in the
    second window resolves the difference.
*   Preserving the report tab's window, strategy, threshold or row kinds across reload or Back.
    They remain tab-local defaults until the share link exists.
*   Database schema, API payload or backup bundle changes. The selected portfolio is not
    exportable state. A replace restore (Backup tab Replace mode) reassigns portfolio ids and
    does not notify this frontend; a stored id is revalidated on the next successful
    portfolio-list load and may preselect another existing portfolio. That residual risk is
    accepted; no callback or list-fingerprint coupling is added.
*   Any backend authentication change: `/auth/login`, `/auth/callback`, the OIDC state cookie
    and `backend_rust/scripts/auth_smoke.sh` stay as they are.
*   Client logging, counters or a telemetry surface for fallback paths. Deterministic tests are
    the chosen coverage.
*   Changing PWA launch behaviour: the manifest `start_url` stays `/` and an installed app opens
    on Dashboard.

## Open Questions

None.

## Critical User Journeys (CUJs)

### CUJ 1: Refresh keeps the current tab and portfolio

*   **Given**: The user is signed in, has two portfolios, and is viewing the Printable Statement
    for the second portfolio.
*   **When**: They reload the page.
*   **Then**: The URL still contains `?tab=statement`, the same portfolio is selected after the
    portfolio list loads, and the devtools Network list shows only the portfolio-list and second
    portfolio requests (no request for a different portfolio first).

### CUJ 2: A tab link opens on the right tab in another browser

*   **Given**: The user copies `/?tab=report` and opens it in a browser profile that has never
    used the app, then signs in.
*   **When**: Sign-in completes and returns to the app.
*   **Then**: The Tax Report tab is active with the default report controls (current year-to-date
    window, realized-only row kinds, FIFO strategy, 30-day threshold), and the first portfolio
    in that account is selected because that browser has no stored preference.

### CUJ 3: Back and Forward walk through visited tabs

*   **Given**: The user starts on Dashboard, clicks Holdings & Tax lots, then Transaction Ledger,
    and opens a sell P&L modal on the ledger.
*   **When**: They press Back once.
*   **Then**: The app returns to Holdings & Tax lots, the sell P&L modal is closed, and the
    address bar matches that tab. Clicking the already active tab does not add a history entry.

### CUJ 4: A tab link opened with an expired session returns to that tab

*   **Given**: The user opens `/?tab=statement` in a tab whose session is missing or older than
    eight hours.
*   **When**: The app receives a 401, redirects to `/auth/login`, and the user signs in.
*   **Then**: The app returns to `/`, reads the saved destination once, validates it as
    same-origin, replaces the URL with it, and shows Printable Statement. If sign-in fails
    (`?auth_error=auth_failed`), the saved destination is cleared, the existing sign-in failure
    banner is shown, and any `tab` parameter present in the URL itself is still normalized and
    applied.

### CUJ 5: A stale remembered portfolio falls back without requests

*   **Given**: `localStorage` holds `portfolio-prism:selected-portfolio` with an id that is no
    longer in the signed-in user's portfolio list.
*   **When**: The app loads any tab.
*   **Then**: The portfolio list is fetched once; no `/api/portfolios/{staleId}` request is made;
    the first portfolio is selected (or no portfolio when the list is empty); the stale key is
    removed. If the list request itself fails, the stored value is left untouched and the error is
    shown.

## Proposed Architecture

The change has four parts: a pure URL/tab-vocabulary helper, the app shell's tab navigation path,
a guarded storage helper with a validated portfolio selection, and a one-use sign-in return
destination. This section owns the rules; the Detailed Implementation Plan owns exact file edits
and test cases.

```text
URL (?tab=…, ?auth_error=…) + sessionStorage saved return destination
     │  pure read on boot (readBootState: no writes, StrictMode-safe)
     ▼
 initial activeTab + authFailed ──▶ mount effect: one replaceState if URL changed,
                                     clearReturnTo() unconditionally (no setState)
 click / anchor ──▶ applyTab(tab, { push: true }) ──▶ pushState via hrefForTab
 popstate ──▶ readTab(location.search) ──▶ applyTab(tab, { push: false })

localStorage: portfolio-prism:selected-portfolio
     │ read when no selection has been confirmed
     ▼
GET /api/portfolios/ (once on mount; explicit refetch after create/delete/demo)
     │ stale response (generation mismatch) ──▶ discard
     │ success + selection ref empty ──▶ stored id in list? select : first? : none
     │                                   stored raw value yields no selection → remove key
     │ success + selection exists ──▶ update list, ignore for selection/key
     └ failure ──▶ keep key and selection; existing error banner

401 from apiFetch ──▶ sessionStorage: portfolio-prism:return-to ──▶ /auth/login
     └── on boot after sign-in: read once, validate same-origin, replaceState, clear key
```

### URL helper and tab vocabulary

A pure module (`frontend/src/utils/urlState.ts`) owns the tab query vocabulary and pure URL
helpers. It has no React imports and no side effects.

*   `TAB_IDS` is the const tuple of the nine ids: `dashboard`, `portfolios`, `analytics`,
    `ledger`, `statement`, `report`, `backup`, `staged`, `access`. Export `TAB_IDS`, `TabId`
    (derived from the tuple), `DEFAULT_TAB` (the first id), and keep `isTabId` module-private.
    `App.tsx` builds private `NAV_ITEMS` from `TAB_IDS` and an exhaustive
    `Record<TabId, { label: string; Icon: LucideIcon }>` metadata table, so ids and rail items
    share one source, order follows `TAB_IDS`, and a missing/extra id is a type error. Nothing
    outside `App.tsx` imports `NAV_ITEMS`.
*   `readTab(search)` reads the first `tab` value with exact case-sensitive matching and returns
    `DEFAULT_TAB` for absent, empty or unknown values. `searchWithTab(search, tab)` reads current
    `URLSearchParams`, deletes all `tab` keys, sets one `tab` only for a valid non-default id,
    preserves other parameters semantically, and returns `''` or `?…`. `hrefForTab(tab, pathname,
    search)` returns `pathname + searchWithTab(search, tab)` for every tab including Dashboard
    ("Dashboard `/`" only means no `tab` when no other parameters remain; Dashboard keeps other
    parameters such as `/?foo=1`). All writes use `window.location.pathname`, never hard-coded `/`,
    and leave `history.state` empty (`{}`) on writes; an entry this app never wrote reports
    `null`.
*   Canonicalization examples (the single authoritative list): `/?tab=dashboard`,
    `/?tab=garbage`, `/?tab=`, `/?tab=&tab=dashboard` normalize to `/`;
    `/?tab=report&tab=garbage` resolves to Report and normalizes to `/?tab=report`;
    `/?tab=garbage&tab=report` resolves to Dashboard and normalizes to `/`;
    `/?tab=report&auth_error=auth_failed` becomes `/?tab=report`;
    `/?tab=dashboard&auth_error=auth_failed` becomes `/`. A non-`auth_failed` `auth_error` value
    is preserved. `normalizeBootUrl(search)` returns `{ search, tab, authFailed }`: compute
    `authFailed` with `.get('auth_error') === 'auth_failed'`, and when it matches delete all
    `auth_error` keys; otherwise preserve the value; then strip to `clean` and return
    `{ search: searchWithTab(clean, readTab(clean)), tab: readTab(clean), authFailed }`. The URL
    helpers never write history.
*   `hrefForTab` is the only URL builder; the app shell has the single history writer.

### Tab navigation in the app shell

`frontend/src/App.tsx` keeps `activeTab: TabId`; the URL is the starting value and the history
mechanism drives updates.

*   **Boot state (no setState in effect; StrictMode-idempotent).** A pure `readBootState()` reads
    current pathname/search and `readReturnTo()` (read-only), ignores a saved destination when
    `new URLSearchParams(search).has('tab')` is true (`/?tab=` counts as tab-present) or
    `auth_error=auth_failed` is present, otherwise uses the saved pathname/search as the effective
    URL, and runs `normalizeBootUrl` on the effective search. It returns `{ tab, effectivePathname,
    effectiveSearch, authFailed }`. Initializers get `activeTab` and `authFailed` from this pure
    read; the mount effect recomputes the same pure read, calls `clearReturnTo()` unconditionally
    (idempotent no-op when absent), and calls `replaceState` only when the canonical
    `effectivePathname + effectiveSearch` differs from the current location. The effect never
    calls `setState`; under StrictMode's second run the canonical URL is already current and the
    clear is a no-op, so both runs are idempotent. No derived boot value is stored in extra
    state. `readBootState` stays module-local in `App.tsx`; item 15 provides its App-level
    coverage.
*   **Single tab-change path.** `applyTab(tab: TabId, options: { push: boolean })` sets
    `activeTab`, clears `sellPnl`, and calls `history.pushState({}, '', hrefForTab(tab,
    window.location.pathname, window.location.search))` only when `options.push` is true and the
    tab differs from the current `activeTab`; `push: false` and same-tab clicks write nothing.
    `applyTab` closes over the current `activeTab`; the `popstate` listener is registered in an
    effect depending on `[applyTab]`, reads `readTab(window.location.search)`, and calls
    `applyTab(tab, { push: false })`. `popstate` never writes history. No effect writes history in
    response to `activeTab`. Unknown or malformed values arriving from a manually edited history
    entry resolve to Dashboard through `readTab` without rewriting history (an accepted residual;
    clicking the already-active Dashboard anchor on such an entry is a no-op).
*   **Nav rail anchors.** The active link's `aria-current="page"` is the single active-state
    source; `index.css` styles `.nav-item[aria-current="page"]` and preserves hover appearance.
    Plain left clicks are intercepted with `preventDefault()` and routed to `applyTab`; modified,
    middle and right clicks are left to the browser. `isPlainLeftClick` is duplicated locally in
    `App.tsx` with a comment naming `BackupPanel.tsx:290-292` (no shared util file; `BackupPanel`
    untouched), and `activateNavItem` with its keydown handling is removed. The clipped
    `.nav-label`, `title` and icon stay. Stale `role="button"` comments are updated.
*   **Account-level tabs and pending panes.** Account-level tabs remain outside the
    `currentPortfolio` guard and render with no portfolio. Portfolio-scoped tabs with no portfolio
    keep showing the existing `No Portfolio Active` pane (`App.tsx:983-991`), including while the
    initial list request is pending or failed; no new loading or suppression state is added.

### Guarded storage and portfolio selection

A module (`frontend/src/utils/storage.ts`) owns the try/catch storage policy shared by the nav
preference, the portfolio key and the saved return destination.

*   Primitives resolve storage inside the guard:
    `readStorage(getStorage: () => Storage, key: string): string | null`,
    `writeStorage(getStorage: () => Storage, key: string, value: string): void`,
    `removeStorage(getStorage: () => Storage, key: string): void`. Passing a thunk keeps
    `window.localStorage`/`window.sessionStorage` property access inside the guarded call, since a
    blocked origin can throw on the getter itself. Reads return `null` and writes/removes no-op
    when access throws. Keys: `NAV_COLLAPSED_KEY = 'portfolio-prism:nav-collapsed'`,
    `SELECTED_PORTFOLIO_KEY = 'portfolio-prism:selected-portfolio'`. The nav rail's boolean
    parsing (`=== 'true'`) stays in `App.tsx`. `parsePortfolioId(raw: string | null): number |
    null` accepts only `/^[1-9]\d*$/`. Export `writeStoredPortfolioId(id)`,
    `removeStoredPortfolioId()` and `parsePortfolioId`; there is no separate
    `readStoredPortfolioId` (resolution reads the raw value and parses it in one step).
    Malformed or unreadable storage behaves as no stored selection and never prevents rendering.
*   **Selection state.** `selectedId` starts `null` and is never seeded directly from storage.
    `selectionRef` (initialized `null`, updated only in `selectPortfolio`, delete/reset and the
    list-resolution handler — never during render) tracks the latest confirmed selection.
    Selection gating uses `selectedId === null` only; no separate loaded flag is added.
*   **Stable list fetch with request generation.** `fetchPortfolios` is a stable callback with no
    `selectedId` dependency and a monotonic request-generation ref. The only overlapping pair it
    guards is the mount-time list fetch versus an explicit post-create/post-demo refetch; a
    response whose generation is not current is discarded entirely. It runs once on mount and is
    called explicitly after create, delete and demo-fund load. On a current successful response,
    merge the list; if `selectionRef.current !== null`, ignore the response for selection and
    storage; otherwise read the raw stored value and parsed id, select a positive integer id
    present in the list, else select the first portfolio or `null` for an empty list, and remove
    the stored key when a raw value exists but yields no selection (malformed or absent). A
    fallback selection is never written back to storage. A failed list fetch leaves the stored key
    and selection untouched and shows the existing error banner.
*   **Selection chokepoint.** `selectPortfolio(id: number)` sets `selectedId`, updates
    `selectionRef`, and writes the positive integer id with `writeStoredPortfolioId`. It is used
    by rail select, create-portfolio success and demo-fund success. Both create and demo-fund load
    update the local list functionally, then select, then refetch the list, resetting the create
    form and closing the modal before the refetch awaits. The post-create/demo refetch restores
    the full list after a mount-time response is superseded/discarded (since
    `mergeLoadedAssets` in `frontend/src/utils/portfolioMerge.ts` maps over incoming only); if the
    refetch fails after a successful POST, the locally appended portfolio stays selected and the
    existing error banner is shown. On the successful-delete path (after the existing 409 early
    return and `res.ok` check), call `removeStoredPortfolioId()` (equivalent to the brief's
    conditional rule under single-window invariants; cross-window divergence is declined scope),
    set `selectedId` and `selectionRef.current` to `null`, and await `fetchPortfolios()`, which
    resolves to the first remaining portfolio or `null` without rewriting the key.
*   **Cross-window behaviour:** two windows share `localStorage`; no `storage` event listener is
    added, and a reload in the second window resolves the difference.

### One-use sign-in return destination

`frontend/src/utils/apiFetch.ts` writes the return destination; `frontend/src/utils/returnTo.ts`
owns its storage and validation using the shared storage primitives with `sessionStorage`.

*   `RETURN_TO_KEY = 'portfolio-prism:return-to'`. `saveReturnTo(pathname, search)` stores
    `pathname + search` inside try/catch (throwing storage writes nothing; redirect still occurs).
    `readReturnTo()` reads without removing and returns `{ pathname, search } | null` (`search`
    is `''` or starts with `?`). `clearReturnTo()` removes the key idempotently.
*   **Validation predicate (normative):** `readReturnTo` accepts only a non-empty string `value`
    where `value.startsWith('/')` and
    `new URL(value, window.location.origin).origin === window.location.origin`; return the parsed
    `pathname`/`search`, otherwise `null`. Protocol-relative and absolute URLs fail the origin
    check; no length, backslash or control-character scan is added. Invalid values are ignored.
*   On a 401, `apiFetch` calls `saveReturnTo(window.location.pathname, window.location.search)`
    immediately before `window.location.assign('/auth/login')`. The `/auth/login` URL itself is
    unchanged.
*   Boot reads the saved destination only when `new URLSearchParams(search).has('tab')` is false
    (`/?tab=` counts as tab-present and disables restore) and `auth_error=auth_failed` is absent.
    A `tab` already in the arrival URL wins; a stale saved value is cleared without being applied.
    The saved destination replaces the effective URL when applied; arrival query parameters are
    not merged into it. Unrelated-parameter preservation applies only to later nav-rail writes.
    Invalid or missing values are ignored. The mount effect calls `clearReturnTo()` unconditionally
    (idempotent). No TTL/timestamp is added; the arrival-has-no-`tab` rule prevents overriding an
    explicit tab link, while an abandoned sign-in followed by a later tab-less URL in the same tab
    is an accepted same-tab-lifetime residual. The absence of a `/`-only pathname restriction and
    a saved `auth_error` strip are likewise unreachable-in-practice residuals recorded in Risks.
*   Backend routes, the OIDC state cookie, and the auth smoke script are not changed. After
    sign-in the backend still redirects to `/`; the frontend restores the saved tab. Sign-out
    keeps the existing `/auth/logout` link and lands on `/` with no tab.

--------------------------------------------------------------------------------

## Alternatives Considered

The issue for this work is [javierarrieta/portfolio-prism#118](https://github.com/javierarrieta/portfolio-prism/issues/118),
authored by Javier Arrieta, who is also the author of this design; the decisions below were made
by that author during brainstorming.

### Alternative A: Put the portfolio id in the URL now

*   **Pros**: A copied link carries the exact portfolio the sender was viewing, so a statement
    link is unambiguous in another browser. Refresh restores both tab and portfolio from the URL
    without a client preference.
*   **Cons**: Longer URLs, validation of unknown or deleted ids in the URL, and the portfolio
    would be duplicated in both the URL and `localStorage` with a precedence rule.
*   **Reason for Rejection**: Rejected by author: the URL carries only the tab; a share link
    carrying the portfolio id and report controls is a later feature. The accepted cost is that
    `/?tab=statement` opened elsewhere lands on that browser's remembered or first portfolio.

### Alternative B: Store the selected portfolio in a cookie

*   **Pros**: Cookies can be read by the server if a later feature needs server-side state; they
    have expiry and path controls.
*   **Cons**: A cookie would be sent on every same-origin request, including the API and static
    assets, for a value the server never reads. It needs `Path`, expiry and `SameSite` decisions,
    adds request-header noise, and adds another storage policy alongside the existing
    `localStorage` preference.
*   **Reason for Rejection**: Rejected by author: `localStorage` matches the existing
    `portfolio-prism:nav-collapsed` preference and the value is never needed by the server.

### Alternative C: Keep the URL in sync with `replaceState` only

*   **Pros**: Simpler implementation with one writer and no `popstate` listener. Refresh,
    bookmarks and copied links still work.
*   **Cons**: Clicking through several tabs leaves only the latest tab in history; Back leaves
    the app instead of returning to the previous tab.
*   **Reason for Rejection**: Rejected by author: Back should return to the previous tab, so tab
    changes add history entries. The accepted cost is that Back now walks through visited tabs
    before leaving the app.

### Alternative D: Add a client router and path routes such as `/statement`

*   **Pros**: Conventional path URLs, automatic route parsing and history handling if the app
    grows nested pages or several URL parameters.
*   **Cons**: A new dependency, rewriting the tab render branches into routes, a not-found route,
    test setup changes, and path handling in hosts/tests. The SPA fallback (`frontend/nginx.conf`)
    allows path routes, but the costs are a new dependency and route/test rewrites for one query
    parameter.
*   **Reason for Rejection**: Rejected by author: the app has nine flat tabs and only one URL
    parameter; query parameters reuse the existing `URLSearchParams` handling and need no
    hosting change. Path routes remain possible if the addressable surface grows.

### Alternative E: Carry the sign-in return path through the backend

*   **Pros**: General return-to handling for any login entry point; the destination is stored in
    the encrypted OIDC state cookie rather than in browser storage.
*   **Cons**: Changes the security-sensitive login flow: a same-origin validation rule is
    required to prevent open redirects, a `#[serde(default)]` field is needed so a login already
    in flight across a deploy still works, and the failure path, `AUTH_MODE=disabled` branch,
    backend auth tests and `scripts/auth_smoke.sh` exact-redirect check are affected.
*   **Reason for Rejection**: Rejected by author: the one-use `sessionStorage` return destination
    in `apiFetch` and boot consumption was chosen, keeping the backend auth flow unchanged.

### Alternative F: Keep the nav rail items as `role="button"` elements

*   **Pros**: No markup change, no test role changes, and the existing keyboard handler keeps
    working as it does today.
*   **Cons**: Once tabs are URLs, users expect to copy a link, middle-click it, or open it in a
    new tab; button elements support none of those.
*   **Reason for Rejection**: Rejected by author: the rail items become real `<a href>` links so
    links can be copied and opened in a new tab.

### Alternative G: Store `{ id, name }` to detect another account

*   **Pros**: A name mismatch could signal that the browser was used by another account or that a
    portfolio was renamed.
*   **Cons**: Portfolio ids are database identity values, so another user's list cannot contain
    the same id unless that portfolio is shared with them. A rename would make the stored entry
    look stale and lose the user's preference for no security gain.
*   **Reason for Rejection**: Rejected by author: membership in the signed-in user's loaded list
    already rules out another user's portfolio; a name comparison would misread a rename.

### Alternative H: Add structured client telemetry for fallback events

*   **Pros**: Counters or logs for unknown tabs, stale stored ids and unavailable storage would
    make production fallback rates visible.
*   **Cons**: The frontend has no logging or metrics surface today; adding one for this feature is
    new infrastructure and scope.
*   **Reason for Rejection**: Rejected by author: deterministic test coverage is enough for this
    feature; no logging or metrics surface is added.

--------------------------------------------------------------------------------

## Non-Functional Requirements

*   **Security and privacy**: The URL carries only a fixed, validated tab id. The saved sign-in
    return destination lives in `sessionStorage` and is validated by the same-origin predicate in
    Proposed Architecture; invalid values are discarded. The stored portfolio value contains only
    a positive integer id. No backend authentication route, cookie or token handling changes.
*   **Performance and request volume**: No portfolio-scoped request runs for an unconfirmed
    stored id, so a stale preference costs zero `/api/portfolios/{id}` calls. The portfolio list
    is fetched once on mount and explicitly refetched after create/delete/demo; selection changes
    do not cause a list fetch. Deep-linking the report tab still runs the report request on load;
    that is accepted because the tab must be usable immediately.
*   **Rollout and rollback**: Frontend-only change; no database migration, API contract change or
    deploy-order dependency. Old links without `?tab=` open Dashboard. Unknown values fall back
    to Dashboard. A stale stored id is ignored and cleared. Rolling back the frontend leaves an
    unknown `localStorage` key that the older bundle ignores.
*   **Accessibility and layout**: Nav rail items keep their accessible names, focus-visible
    styling and collapsed clipping through the existing `.nav-item`/`.nav-label` CSS; anchors add
    native link behaviour, `aria-current="page"` marks the active link, and keyboard activation
    is native. Active-tab styling and hover appearance are preserved by the CSS selector updates
    in item 6. No heading hierarchy or table layout is changed.
*   **Testing**: URL, storage and return logic are isolated in pure modules with direct unit
    tests; `test/setup.ts` resets history, `localStorage` and `sessionStorage` between cases so URL
    and storage state cannot leak between cases.

--------------------------------------------------------------------------------

## Risks & Mitigations

An **accepted residual** below is a known failure mode deliberately left without code mitigation;
all other rows name a mitigation.

| Failure mode / limit | Mitigation or accepted residual |
| :-- | :-- |
| Stale saved return destination survives in `sessionStorage` | Validated by the same-origin predicate; restored only when `URLSearchParams.has('tab')` is false and sign-in did not fail; `clearReturnTo()` runs unconditionally on boot, clearing absent, invalid, consumed, tab-wins and failed-sign-in keys. No TTL/timestamp is added — an abandoned sign-in followed by a later tab-less URL in the same tab can still be overridden: accepted residual. |
| Restored destination with a non-`/` pathname or a saved `auth_error` | Predicate accepts any same-origin path; a saved `auth_error=auth_failed` could show the sign-in failure banner, and `/foo` is served by the SPA fallback. Both are unreachable from app code (boot strips `auth_error` before `apiFetch`; backend redirects `/`; no route renders off `/`): accepted residual. |
| History stack grows with repeated tab clicks | Entries correspond to the user's own tab clicks; browsers cap session history: accepted residual, no depth cap. |
| Scroll position retained across Back/Forward | Browser default behavior for same-document history: accepted residual, no manual scroll restoration. |
| Storage access throws, is blocked, corrupt or over quota | `storage.ts` primitives resolve the storage object inside try/catch and return `null`/no-op on any access failure, including a throwing `window.localStorage`/`sessionStorage` getter; malformed values behave as missing; values are two `localStorage` keys and one `sessionStorage` key, so quota is not a practical limit. |
| Failed initial portfolio-list fetch | Stored key and selection stay untouched; the existing error banner and `No Portfolio Active` pane/recovery remain available; no request is issued for an unconfirmed id. |
| Deep-linked portfolio tab before the list resolves | The existing `No Portfolio Active` pane (including its Load Demonstration Fund button) can render briefly while the initial list request is pending even for a user with portfolios; this is the pre-existing cold-load first paint and accepted residual. |
| Late portfolio-list response after create/demo selection | Monotonic request-generation ref discards superseded responses entirely (the only overlapping pair is the mount fetch vs explicit post-create/post-demo refetch); for a current response with a selection, list updates while selection and stored key are untouched. Create/demo use select-then-refetch with a functional local append, preserving selection and key if refetch fails. |
| Stale anchor href on first paint after boot `replaceState` | Unmodified clicks recompute the href/preventDefault at click time; the first `GET /api/portfolios/` response updates state and rerenders. Until that response, only a modified/middle click can carry a pre-normalization non-`tab` parameter (e.g. `auth_error`) into a new tab: accepted residual, no `canonicalSearch` state, no dedicated test. |
| Replace backup restore reassigns portfolio ids | Membership in the loaded list is the only acceptance test; a restored id may preselect another existing portfolio, visible in the rail and one click to correct: accepted residual; no cross-component callback or list fingerprint is added. |
| Deep-linked report request on reload | The report request runs once the confirmed selection is loaded; accepted because the tab must be usable immediately. Report controls reset to defaults until the future share link. |
| Stale or foreign stored portfolio id | Ids are global identity values; membership in the signed-in user's loaded list rejects absent ids; the key is removed and first/none is selected; no request is made for the stale id. Malformed raw values are removed on a successful list load. |
| Shared browser used by another account | Membership in the current user's returned list resolves to their first portfolio; the previous user's id is not sent to the API. |
| Non-canonical manually edited history entry | `readTab` resolves unknown values to Dashboard; `popstate` never writes history, and clicking the already-active Dashboard anchor is a no-op: accepted residual, a manual entry is not canonicalized. |
| PWA launch | Manifest `start_url` remains `/`; installed app opens Dashboard; expected and unchanged. |

--------------------------------------------------------------------------------

## Additional Resources

*   [GitHub issue #118](https://github.com/javierarrieta/portfolio-prism/issues/118)
*   Auth flow reference: [docs/auth-testing.md](../../auth-testing.md)
*   Brainstorm brief and drift report: drafting artifacts in the worktree root, not checked-in
    documents (no repository links).

## Future Improvements

*   **Share link**: Carry the portfolio id and report controls (window, row kinds, strategy,
    threshold) in the URL. The URL helper preserves unrelated parameters and validates known ids
    so those parameters can be added without a rewrite.
*   **Cross-tab selection sync**: Listen to `storage` events so two open windows agree on the
    selected portfolio without a reload.
*   **Cross-device preference**: Store the selected portfolio server-side if per-user preference
    sync across devices becomes desirable.
*   **Fallback visibility**: If a client reporting surface is added later, report unknown-tab,
    stale-portfolio and storage-unavailable fallbacks for operational visibility.

--------------------------------------------------------------------------------

## Detailed Implementation Plan

### Target Files to Create/Modify

**Unchanged test file:** `frontend/src/test/components/AppSignOut.test.tsx` — the sign-out link
remains `/auth/logout` exactly as tested; no edit is planned.

#### 1. `frontend/src/utils/urlState.ts` (Create)

*   **Type / Scope**: Pure TypeScript URL and tab-vocabulary module (no React imports, no side
    effects).
*   **Proposed Changes**: Export `TAB_IDS` (nine-id const tuple), `type TabId =
    (typeof TAB_IDS)[number]`, `DEFAULT_TAB: TabId = TAB_IDS[0]`; keep `isTabId` module-private.
    Export `readTab`, `searchWithTab` (exported for direct unit tests), `hrefForTab`, and
    `normalizeBootUrl(search): { search, tab, authFailed }` per the formulas in Proposed
    Architecture (`normalizeBootUrl` strips `auth_error` per the `.get()`/delete-all rule to
    `clean`, then returns `searchWithTab(clean, readTab(clean))`, `readTab(clean)`, `authFailed`).
    Helpers never write history or storage. Do not define or export `NAV_ITEMS` here.

#### 2. `frontend/src/utils/storage.ts` (Create)

*   **Type / Scope**: Guarded browser-storage helper shared by localStorage and sessionStorage.
*   **Proposed Changes**: Export key constants `NAV_COLLAPSED_KEY = 'portfolio-prism:nav-collapsed'`,
    `SELECTED_PORTFOLIO_KEY = 'portfolio-prism:selected-portfolio'`. Export
    `readStorage(getStorage: () => Storage, key: string): string | null`,
    `writeStorage(getStorage: () => Storage, key: string, value: string): void`,
    `removeStorage(getStorage: () => Storage, key: string): void`; `parsePortfolioId(raw: string |
    null): number | null`; `writeStoredPortfolioId(id)`; `removeStoredPortfolioId()`. Do not export
    `readStoredPortfolioId`; resolution reads raw via `readStorage(() => window.localStorage,
    SELECTED_PORTFOLIO_KEY)` and parses with `parsePortfolioId(raw)`. Each primitive resolves the
    storage object inside try/catch. No schema or migration layer.

#### 3. `frontend/src/utils/returnTo.ts` (Create)

*   **Type / Scope**: One-use sign-in return-destination helper using `sessionStorage`.
*   **Proposed Changes**: Export `RETURN_TO_KEY = 'portfolio-prism:return-to'`,
    `saveReturnTo(pathname: string, search: string): void`,
    `readReturnTo(): { pathname: string; search: string } | null` and `clearReturnTo(): void`.
    Use the shared storage primitives with a `() => window.sessionStorage` thunk, wrapped so
    throwing storage is a no-op. `saveReturnTo` stores `pathname + search`. `readReturnTo` reads
    without removing and applies the validation predicate in Proposed Architecture. `clearReturnTo`
    removes the key idempotently.

#### 4. `frontend/src/App.tsx` (Modify)

*   **Type / Scope**: App shell state, navigation, portfolio selection, boot handling.
*   **Proposed Changes**:
    *   Import `TabId`, `readTab`, `hrefForTab`, `normalizeBootUrl` from `urlState.ts`; import
      `NAV_COLLAPSED_KEY`, `SELECTED_PORTFOLIO_KEY`, `readStorage`, `writeStorage`,
      `writeStoredPortfolioId`, `removeStoredPortfolioId`, `parsePortfolioId` from `storage.ts`;
      add `readReturnTo`/`clearReturnTo` imports from `returnTo.ts` in Phase D. Keep
      `NAV_META: Record<TabId, { label: string; Icon: LucideIcon }>` and
      `NAV_ITEMS = TAB_IDS.map(id => ({ id, ...NAV_META[id] }))` private in this file (import
      `TAB_IDS` from `urlState.ts`); remove the local `DEFAULT_TAB` constant. Remove
      `activateNavItem`, drop the `React` default import (its only use is the removed
      `React.KeyboardEvent` annotation), and import only the named hooks/types still used.
    *   Implement pure module-local `readBootState()` per Proposed Architecture. Seed initial state
      from pure reads: `const [activeTab, setActiveTab] = useState<TabId>(() =>
      readBootState().tab);` and `const [authFailed] = useState(() => readBootState().authFailed);`
      (no extra retained boot-state object). The mount effect recomputes
      `const boot = readBootState()`, calls `clearReturnTo()` unconditionally, and calls
      `history.replaceState({}, '', boot.effectivePathname + boot.effectiveSearch)` only when
      that canonical URL differs from `window.location.pathname + window.location.search`. Do not
      call `setState` in the effect; initializers/effect are pure and idempotent under StrictMode.
      Remove the existing separate `auth_error` strip effect (`App.tsx:664-673`) and replace the
      existing `authFailed` `useState` initializer (`App.tsx:204-206`) with this boot state.
    *   Implement `applyTab(tab: TabId, options: { push: boolean })` as a memoized callback over
      the current `activeTab`: set `activeTab`, clear `sellPnl`, and call
      `history.pushState({}, '', hrefForTab(tab, window.location.pathname,
      window.location.search))` only when `options.push` is true and `tab !== activeTab`; `push:
      false` and same-tab clicks write nothing. Register the `popstate` listener in an effect
      depending on `[applyTab]`, reading `readTab(window.location.search)` and calling
      `applyTab(tab, { push: false })`; no effect writes history in response to `activeTab`.
    *   Render nav items as `<li><a className="nav-item" href={hrefForTab(id, window.location.pathname, window.location.search)} aria-current={id === activeTab ? 'page' : undefined} title={label} onClick={...}>…</a></li>`
      inside `.nav-menu` (the `<li>` has no class; the anchor carries `nav-item`). Define a
      module-local `isPlainLeftClick(event)` with the same predicate as `BackupPanel.tsx:290-292`
      (`event.button === 0 && !metaKey && !ctrlKey && !shiftKey && !altKey`) and a comment naming
      that source; do not edit `BackupPanel.tsx` or add a shared util. For plain left clicks call
      `event.preventDefault()` unconditionally and `applyTab(id, { push: true })`;
      modified/middle/right clicks are left to the browser. Remove `role="button"`, `tabIndex`
      and `onKeyDown`; keep `title`, icon and `.nav-label`. Update stale comments describing nav
      items as `role="button"` or mentioning the keyboard handler in `App.tsx`, including the
      `NAV_ITEMS` docstring (`App.tsx:54-59`) and block comments at `:234-235` and `:726-732`.
    *   Replace local `readNavCollapsed`/`writeNavCollapsed` internals with
      `readStorage(() => window.localStorage, NAV_COLLAPSED_KEY)` and
      `writeStorage(() => window.localStorage, NAV_COLLAPSED_KEY, ...)` keeping exact `'true'`
      parsing and fallback. This extraction is part of Phase B.
    *   Add `selectionRef` per Proposed Architecture (initialized `null`, updated only in
      `selectPortfolio`, delete/reset and list-response resolution). `selectedId` starts `null`
      and is never seeded from storage. Add `selectPortfolio(id)` setting
      `selectedId`/`selectionRef.current` and calling `writeStoredPortfolioId(id)`; use it for
      rail select, create success and demo-fund success.
    *   Make `fetchPortfolios` stable (`useCallback(..., [])`) with a monotonic request-generation
      ref (guarding only the mount fetch vs explicit post-create/post-demo refetch). It runs once
      on mount and explicitly after create, delete and demo-fund load. Discard responses whose
      generation is stale. On current success, merge the list; if `selectionRef.current !== null`
      ignore for selection/storage; otherwise run these ordered steps:
        *   read `const raw = readStorage(() => window.localStorage, SELECTED_PORTFOLIO_KEY)` and
            `const id = parsePortfolioId(raw)`;
        *   if `id !== null` and the list contains it, select `id`; else select the first
            portfolio's id, or `null` for an empty list;
        *   if `raw !== null` and no selection was yielded (malformed or absent), call
            `removeStoredPortfolioId()`. A fallback selection is never written back.
      Call `setLoading(false)` on success; on error call `setError(err.message)` and
      `setLoading(false)` leaving key/selection untouched.
    *   Create and demo-fund success both update local portfolios functionally
      (`setPortfolios(prev => [...prev.filter(p => p.id !== id), portfolio])`), call
      `selectPortfolio(id)`, reset create form fields and close the create modal (create only)
      before awaiting `fetchPortfolios()`; if that refetch fails after a successful POST, the
      locally appended portfolio stays selected and the existing error banner is shown.
    *   On delete: on the successful-delete path (after the existing 409 early return and
      `res.ok` check), call `removeStoredPortfolioId()`, set `selectedId` and
      `selectionRef.current` to `null`, await `fetchPortfolios()` (resolves first remaining or
      `null` without rewriting key), then clear loading.
    *   Keep the existing detail effect guard (`if (selectedId)`) and report effect checks; do not
      add gates. Keep the existing render branch for portfolio-scoped tabs: the existing
      `No Portfolio Active` pane renders while the initial list is pending or failed;
      account-level tabs keep rendering regardless of list state.

#### 5. `frontend/src/utils/apiFetch.ts` (Modify)

*   **Type / Scope**: API fetch wrapper.
*   **Proposed Changes**: Import `saveReturnTo`; in the existing 401 branch call
    `saveReturnTo(window.location.pathname, window.location.search)` immediately before
    `window.location.assign('/auth/login')`. Keep the response return and exact `/auth/login` URL
    unchanged; throwing `sessionStorage` is handled inside `saveReturnTo` and does not stop the
    redirect.

#### 6. `frontend/src/index.css` (Modify)

*   **Type / Scope**: Navigation active-state/hover/comment update.
*   **Proposed Changes**: Rename the `.nav-item.active` selectors to
    `.nav-item[aria-current="page"]`: the combined rule at `index.css:192` becomes
    `.nav-item:hover, .nav-item[aria-current="page"] { ... }` and the active rule at `:197`
    becomes `.nav-item[aria-current="page"] { ... }`; add `filter: none;` to the combined hover
    rule so global `a:hover { filter: brightness(1.2) }` does not change nav appearance. Keep
    `.nav-item`, `.nav-label` and `.app-container--nav-collapsed .nav-item` selector names
    unchanged so they match the anchor. Update the `role="button"`/`tabIndex 0` comment near
    `.nav-item:focus-visible`. Add the active-selector assertion in item 19
    (`NavRailCss.test.ts`), not item 12 (jsdom cannot see CSS). Do not edit the four raw comment
    strings pinned by `NavRailCss.test.ts` (`1424px of container`, `at most 1254px`, `a 1454px
    grid`, `1634px viewport`).

#### 7. `frontend/src/test/setup.ts` (Modify)

*   **Type / Scope**: Shared vitest setup.
*   **Proposed Changes**: Extend the existing `afterEach` to reset the URL to `/` with
    `window.history.replaceState({}, '', '/')` and clear both `localStorage` and
    `sessionStorage` in try/catch wrappers so an environment without working storage does not
    fail setup, in addition to `server.resetHandlers()`.

#### 8. `frontend/src/test/utils/urlState.test.ts` (Create)

*   **Type / Scope**: Unit tests for the pure URL/tab module.
*   **Proposed Changes**: Cover `TAB_IDS` and `DEFAULT_TAB`; all nine ids reading/writing back
    unchanged; Dashboard written as `/` and normalized from `?tab=dashboard`; unknown, wrong-case,
    empty and duplicate `tab` cases (include all duplicate-`tab` canonicalization examples from
    Proposed Architecture and `hrefForTab('dashboard', '/', '?foo=1') === '/?foo=1'`);
    unrelated query parameters preserved; `auth_error=auth_failed` removed while tab survives;
    non-`auth_failed` preserved; duplicate `auth_error` (`?auth_error=other&auth_error=
    auth_failed`) follows `.get() === 'auth_failed'` + delete-all rule; `normalizeBootUrl` return
    shape and `authFailed`. Do not import `NAV_ITEMS`.

#### 9. `frontend/src/test/utils/storage.test.ts` (Create)

*   **Type / Scope**: Unit tests for guarded storage primitives and portfolio id parsing.
*   **Proposed Changes**: Cover read/write/remove on both `localStorage` and `sessionStorage`
    through thunks; `parsePortfolioId` accepting positive integers and rejecting `null`, `''`,
    `NaN`, `0`, negatives, decimals, signs, whitespace, leading zeros (`007`) and non-numeric
    strings; `writeStoredPortfolioId`/`removeStoredPortfolioId`; missing keys; mocks where
    `getItem`/`setItem`/`removeItem` throw; and property getter throws for both
    `window.localStorage` and `window.sessionStorage`, asserting reads return `null` and
    writes/removes do not throw.

#### 10. `frontend/src/test/utils/returnTo.test.ts` (Create)

*   **Type / Scope**: Unit tests for the saved sign-in return destination.
*   **Proposed Changes**: Cover `saveReturnTo`/`readReturnTo` round trip (search `''` and
    `'?tab=statement'`), read not removing key; `clearReturnTo` idempotent removal; invalid inputs
    rejected per validation predicate (`''`, `//evil.example`, absolute URLs, non-`/` strings,
    origin-mismatch values, malformed) yield `null`; parsed `pathname`/`search` returned for valid
    same-origin relative paths; throwing `sessionStorage` (operation and getter) no-ops.

#### 11. `frontend/src/test/utils/apiFetch.test.ts` (Modify)

*   **Type / Scope**: Existing fetch-wrapper tests.
*   **Proposed Changes**: Add explicit `pathname`/`search` to every mocked `window.location`
    object (four call sites in this file), and use `history.replaceState` only in the case that
    asserts a specific saved value; keep `/auth/login` assertions. Add 401 cases that save current
    pathname and search to `sessionStorage` before redirecting, asserting call order with a local
    `order: string[]` populated via `vi.spyOn(Storage.prototype, 'setItem')` pushing `'save'` and
    the mocked `assign` pushing `'assign'`, asserting `['save','assign']`; non-401 saves nothing;
    storage access that throws still redirects.

#### 12. `frontend/src/test/components/AppNavRail.test.tsx` (Modify)

*   **Type / Scope**: Existing rail tests.
*   **Proposed Changes**: Change nav-item role queries from `button` to `link`, assert each href
    (Dashboard `/` with no other params, others `/?tab=<id>`) and `aria-current="page"` on active
    link/absence on inactive (replace three `toHaveClass('active')` assertions). Do not add a
    `NAV_ITEMS`/`TAB_IDS` alignment assertion; `Record<TabId,...>` construction is compile-time
    exhaustive. Update keyboard test to native anchor Enter activation (`@testing-library/user-event`
    v14 synthesizes Enter click on focused `<a href>`); if that behavior is absent in 14.6.1, use
    `fireEvent.click`/handler check; no keydown handler remains. Keep collapse/expand button
    tests, accessible names, focus order and storage-throw tests (now exercising `storage.ts`).

#### 13. `frontend/src/test/components/AppAuthError.test.tsx` (Modify)

*   **Type / Scope**: Existing sign-in failure banner tests.
*   **Proposed Changes**: Keep three existing behaviors and add `?tab=report&auth_error=auth_failed`
    becomes `/?tab=report`; `?auth_error=auth_failed&tab=dashboard` becomes `/`; non-`auth_failed`
    preserved; duplicate `auth_error` follows `.get()` rule. Failed-sign-in-clears-
    `portfolio-prism:return-to` assertion is added in Phase D.

#### 14. `frontend/src/test/components/AppAssetDelete.test.tsx` (Modify)

*   **Type / Scope**: Existing asset-delete navigation tests.
*   **Proposed Changes**: In Phase B, change both nav-item role queries for `Holdings & Tax lots`
    (`:120` and `:167`) from `button` to `link`. In Phase C, replace the race case
    (`:76-140`, header comment `:8-20`, stale sentence `:13-16`) with a late-list-response case
    driven by the **create-portfolio select-then-refetch**:
    override `POST /api/portfolios` to return a known id distinct from existing list ids
    (e.g. 3); use a stateful/overridden list handler whose held refetch response is released
    containing the created portfolio id with an asset id matching the `GET
    /api/portfolios/:id` detail payload (`portfolioWith([11,12,13])`), e.g.
    `[{ ...portfolioWith([]), id: createdId }]`; let detail fill rows, release the list response,
    click the trash, assert the existing `shows 3 transactions for AAPL.` text and retain the
    existing deleted-body assertion (`{ transaction_ids: [11, 12, 13] }`). Update file-header
    comment. The query at `:120` disappears with the replaced case; `:167` remains a link query.

#### 15. `frontend/src/test/components/AppTabUrl.test.tsx` (Create)

*   **Type / Scope**: App-level URL/navigation tests using MSW handlers.
*   **Proposed Changes**: Cover deep links opening requested tab; canonicalization examples from
    Proposed Architecture; anchor hrefs and `aria-current`; clicking a tab anchor updates URL and
    pushes one entry (assert `history.length` before/after delta, not absolute); clicking active
    tab adds no entry; modified/middle clicks not intercepted — dispatch
    `fireEvent.click(link, { ctrlKey: true })` and `{ button: 1 }` and assert URL/search and
    `history.length` unchanged and `aria-current` unchanged (do not rely on jsdom navigation,
    which logs unimplemented-navigation error for unprevented anchors); `popstate` changes tab and
    closes open sell P&L modal — set prior URL with `replaceState`/`pushState` and dispatch
    `new PopStateEvent('popstate')` (not `history.back()`); `auth_error` + `tab` combinations;
    saved `sessionStorage` destination restored once and key cleared when arrival has no `tab`;
    arrival with `?tab=` or a `tab` value ignores/clears stale saved destination without
    applying; saved destination replaces effective URL (arrival unrelated params not merged);
    failed sign-in clears saved destination and shows banner/tab from URL.

#### 16. `frontend/src/test/components/AppPortfolioSelect.test.tsx` (Create)

*   **Type / Scope**: App-level portfolio preference tests using MSW.
*   **Proposed Changes**: Cover stored id selecting matching portfolio after list load; stale
    stored id making zero `/api/portfolios/{staleId}` requests (use seen-array MSW handler override
    precedent at `AppReport.test.tsx:10-27`), falling back to first and clearing key; malformed
    stored value cleaned on successful list load; failed list request leaves stored value
    untouched; `/portfolios/` fetched once on mount and not refetched on selection changes;
    creating a portfolio while initial list request is held pending preserves new portfolio in
    rail, header and panes — use a stateful MSW list override whose response includes the created
    id (default handlers are stateless); creating after failed list load works and detail runs;
    rail select, create and demo-fund persist key; delete clears key and selects first remaining
    (or none) without rewriting fallback key. The delete control renders only for the currently
    selected portfolio, so the "stored key names another portfolio" case cannot arise through the
    UI and no test for it is written. Malformed/leading-zero/storage-throwing values behave as no
    selection and still render; existing `No Portfolio Active` pane remains visible for
    pending/failed lists.

#### 17. `frontend/e2e/statement.smoke.mjs` (Modify)

*   **Type / Scope**: Statement smoke comment only.
*   **Proposed Changes**: Update the comment that says nav items carry `role="button"` to say
    they are anchors; text-based click selector continues to work. No behavior change.

#### 18. `frontend/src/test/components/AppStatement.test.tsx` (Modify)

*   **Type / Scope**: Comment-only navigation note update.
*   **Proposed Changes**: Update the stale comment at `:15-18` that describes nav items as
    `<li role="button" tabIndex={0}>` to describe the anchor markup; no behavior change.

#### 19. `frontend/src/test/components/NavRailCss.test.ts` (Modify)

*   **Type / Scope**: CSS assertion for migrated active selector.
*   **Proposed Changes**: Add one assertion that `ruleBody('.nav-item[aria-current="page"]')`
    contains `var(--color-primary-glow)` (and that the combined hover rule includes `filter:
    none`), verifying the CSS selector migration that jsdom cannot see. Do not touch the four raw
    comment strings pinned at `:110-113`; keep existing `.app-container`/`.nav-label`/
    `.main-content`/no-`!important` assertions.

### Implementation Phases

Each phase leaves the tree type-checkable and each phase's listed suites passing; each gate runs
from `frontend/`.

*   **Phase A — Helper modules and test setup.** Items 1–3, 7–10. Gate:
    `npm run typecheck && npm run lint && npx vitest run src/test/utils/urlState.test.ts src/test/utils/storage.test.ts src/test/utils/returnTo.test.ts`.
*   **Phase B — Tab URL, anchors, popstate and boot normalization.** Item 4 tab-navigation/boot
    and nav-collapsed storage extraction (without saved-return restore; add `readReturnTo`/
    `clearReturnTo` imports in Phase D), item 6, items 12–13 (tab/auth_error combinations only;
    failed-clear assertion deferred to Phase D), item 14's nav-query role updates (`:120`, `:167`),
    item 15 URL/tab/boot tests, items 17–19 (comments and CSS assertion). Gate:
    `npm run typecheck && npm run lint && npx vitest run src/test/components/AppNavRail.test.tsx src/test/components/AppAuthError.test.tsx src/test/components/AppTabUrl.test.tsx src/test/components/AppAssetDelete.test.tsx src/test/components/NavRailCss.test.ts`.
*   **Phase C — Portfolio selection.** Item 4 portfolio-selection scope (selection chokepoint,
    stable fetch/generation ref, create/demo functional update + refetch, delete), item 14
    race-case replacement, item 16. Gate:
    `npm run typecheck && npm run lint && npx vitest run src/test/components/AppPortfolioSelect.test.tsx src/test/components/AppAssetDelete.test.tsx`.
*   **Phase D — Sign-in return destination.** Item 4 saved-return boot extension (add
    `readReturnTo`/`clearReturnTo` imports), item 5, item 11, deferred item 13 failed-clear
    assertion, remaining item 15 return tests. Gate:
    `npm run typecheck && npm run lint && npx vitest run && npm run build`.

### Verification Plan

*   **Compilation/Build**: Run `cd frontend && npm run typecheck` and `npm run build`.
*   **Unit and component tests**: Run `cd frontend && npx vitest run`; all existing tests plus the
    new URL, storage, returnTo, tab and portfolio-selection tests and updated asset-delete tests
    must pass. The stale-id test must assert zero requests for the stale portfolio id, not just a
    fallback result.
*   **Static Analysis & Linting**: Run `cd frontend && npm run lint`.
*   **E2E smokes**: CI's `e2e-smoke` job runs both `npm run e2e:sell-pnl` and
    `npm run e2e:statement`; they click nav items by text and are expected to remain valid with
    anchors — CI verifies this. They are not run locally in this plan unless a browser harness is
    available.
*   **Manual Verification**:
    *   **Prerequisites**: Start the dev Postgres cluster
      (`nix-shell -p postgresql_18 --run 'bash backend_rust/scripts/dev-db.sh'` prints the
      `DATABASE_URL`; `./start.sh` exports it and `AUTH_MODE=disabled` and does not start
      Postgres itself), then open `http://localhost:5173`. Automated suites use the MSW mock
      server, no database. Under `AUTH_MODE=disabled` the placeholder user can create two
      portfolios with New Portfolio or Load Demonstration Fund (and add a SELL transaction via
      the ledger). Steps needing a real sign-in are marked **OIDC-only**: copy
      `.auth-test.env.example` to `.auth-test.env`, fill in the four variables
      (`docs/auth-testing.md:283-286`), and run `docker-compose.auth-test.yml` with that env file.
    *   Open Printable Statement for a second portfolio from the rail; refresh; confirm
      `?tab=statement` remains, the second portfolio is selected, and devtools Network shows the
      portfolio-list request followed by the second portfolio only (no request for a different
      portfolio first).
    *   **OIDC-only:** Copy `/?tab=report` into a private browser window; sign in; confirm Tax
      Report opens with the first portfolio and default report controls: current year-to-date
      `from`/`to`, realized-only row kinds, `FIFO`, 30-day threshold.
    *   Visit Dashboard → Holdings & Tax lots → Transaction Ledger; open a sell P&L modal on the
      ledger; press Back once and confirm Holdings & Tax lots is shown, the modal is closed and
      the URL matches `?tab=portfolios`; click the active tab and confirm no new entry. In a
      fresh tab, open `/?tab=ledger` directly, reload, press Back once and confirm the browser
      navigates away from the app rather than to a duplicate tab entry.
    *   **OIDC-only:** Expire/clear the session and open `/?tab=statement`; sign in; confirm
      Printable Statement opens from the saved destination. Repeat with a failed sign-in:
      confirm the sign-in failure banner appears, `portfolio-prism:return-to` is absent from
      sessionStorage, and any tab shown comes from the URL itself rather than the saved
      destination.
    *   Set `portfolio-prism:selected-portfolio` to a nonexistent id in devtools; reload; confirm
      no request for that id, the first portfolio is selected and the key is removed. Simulate a
      throwing storage access in devtools (override `Storage.prototype.getItem`/`setItem` to
      throw) and confirm the app still renders; storage-throw behavior is also covered by unit
      tests. Simulate a failed portfolio list request and confirm the stored key is untouched and
      the `No Portfolio Active` pane remains visible.
*   **Backend gates**: The plan modifies no backend file. Backend tests and
    `backend_rust/scripts/auth_smoke.sh` are not run locally for this diff; existing CI jobs
    remain the gate.

--------------------------------------------------------------------------------

*Drafted with EGM*
