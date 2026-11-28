# React + Vite

This template provides a minimal setup to get React working in Vite with HMR and some ESLint rules.

Currently, two official plugins are available:

- [@vitejs/plugin-react](https://github.com/vitejs/vite-plugin-react/blob/main/packages/plugin-react) uses [Oxc](https://oxc.rs)
- [@vitejs/plugin-react-swc](https://github.com/vitejs/vite-plugin-react/blob/main/packages/plugin-react-swc) uses [SWC](https://swc.rs/)

## React Compiler

The React Compiler is not enabled on this template because of its impact on dev & build performances. To add it, see [this documentation](https://react.dev/learn/react-compiler/installation).

## Installed as an app

Chrome and Edge offer **Install Portfolio Prism** (address-bar install icon, or the ⋮ menu) and
open the site in its own window with its own icon. Live at
`https://portfolio.titan.arrieta.eu/`; the requirement is a secure context, so `npm run dev`
installs too (`localhost` counts as trustworthy).

This is deliberately the small version: a manifest and icons, **no service worker and no
offline mode**. Chromium dropped the service-worker requirement for installability in Chrome
112, so nothing is bought by adding one — and an app that displays tax lots has no business
serving a cached shell, where the failure is a plausible-looking screen of stale numbers.
Every launch goes to the network.

| File | Role |
|---|---|
| `public/manifest.webmanifest` | The whole feature. `id: "/"` pins the app's identity so a future path change moves the existing install instead of adding a second icon. |
| `public/icons/icon-{192,512}.png` | Rendered from `public/logo.svg`, transparent background, committed so the Docker build needs no rasteriser. |
| `index.html` | `<link rel="manifest">` and a `theme-color` matching `--bg-dark`. |
| `nginx.conf` | `location = /manifest.webmanifest` sets `application/manifest+json`. |

**What the nginx line does — and does not — do.** nginx's shipped `mime.types` has no
`.webmanifest` entry (a patch to add it was posted in 2019 and never merged), so without the
block the file goes out as `text/plain`. Measured against the built `dist/` with a real nginx,
then asked of Chromium 158 over CDP: **Chromium fetches and parses the manifest either way**, no
errors reported either way. So that line is not what makes the install prompt appear. It is
there because `application/manifest+json` is the registered type and the HTML standard lets an
engine ignore a manifest that is not a JSON type — Chromium does not exercise that allowance,
no other engine was measured. It is written as a scoped `location =` rather than a
`types { … }` block because `types` *replaces* the inherited map and would serve every other
asset as `text/plain`.

Nothing checks that nginx line automatically. `src/test/utils/PwaManifest.test.ts` checks the
manifest and the link — including that each committed PNG really is the size the manifest
declares — because every way a manifest fails is silent: no console error, no failed request,
just an install prompt that never appears.

### Regenerating the icons

```bash
npm run icons:pwa                      # or: nix-shell -p librsvg --run 'npm run icons:pwa'
```

`scripts/make-pwa-icons.mjs` renders `public/logo.svg` with `rsvg-convert` at the sizes the
manifest names. Commit the output; the sizes must stay in step with the manifest, and the test
above fails if they drift.

### Checking it

DevTools → Application → Manifest reports what Chromium parsed and any reason it will not
install. If the panel says no manifest was linked, check the Content-Type of
`/manifest.webmanifest` before anything else.

Do not trust a headless probe for this. `Page.getAppManifest` — the CDP call behind that panel —
returns *parse* errors only: served a manifest with an unresolvable icon and
`display: "browser"`, it reported none, and `Page.installability` no longer exists in Chrome
158. What a headless run can show is that the file is fetched, parsed, and complete; whether the
browser offers the install is the part that needs a real browser.

## Expanding the ESLint configuration

If you are developing a production application, we recommend using TypeScript with type-aware lint rules enabled. Check out the [TS template](https://github.com/vitejs/vite/tree/main/packages/create-vite/template-react-ts) for information on how to integrate TypeScript and [`typescript-eslint`](https://typescript-eslint.io) in your project.
