# Agent Instructions

## Overview
Portfolio Prism: Full-stack app for portfolio management and tax lot (FIFO/LIFO/Hybrid) calculations.

## Architecture
- **Backend**: Rust (Rocket) in `backend_rust/`. Uses **Postgres** (see *Database* below) via SQLx.
- **Frontend**: React + Vite in `frontend/`.

## Commands

### Run Everything
From root:
```bash
./start.sh
```

### Backend
- **Local database**: `nix-shell -p postgresql_18 --run 'bash scripts/dev-db.sh'`
  (from `backend_rust/`). Prints the `DATABASE_URL` to export. Stop with
  `scripts/dev-db-stop.sh`. There is no SQLite fallback: the engine is Postgres
  only, and the tests run against the same engine as production.
- **Start API**: `cargo run` (run from `backend_rust/`). In development this needs
  `AUTH_MODE=disabled` in the environment — `./start.sh` exports it. Without it the
  backend refuses to start, naming what is missing.
- **Test**: `cargo test` (run from `backend_rust/`)
- **Update OpenAPI Spec**: When API routes or schemas change, regenerate and save:
  ```bash
  cd backend_rust
  cargo run --bin backend_rust -- --print-openapi > ../docs/openapi/openapi.json
  ```
  `--print-openapi` is checked before configuration, the database, and the network,
  so it needs no database, no running server, and no OIDC configuration. The
  previous procedure started the real server and curled it; that server now refuses
  to launch without OIDC configuration, so the old command no longer works.

### Frontend
- **Dev Server**: `npm run dev` (run from `frontend/`)
- **Lint**: `npm run lint` (run from `frontend/`)
- **PWA icons**: `npm run icons:pwa` (run from `frontend/`) re-renders `public/icons/*.png`
  from `public/logo.svg` with `rsvg-convert`, so it needs librsvg on PATH:
  `nix-shell -p librsvg --run 'npm run icons:pwa'`. The PNGs are committed and the build never
  regenerates them; `src/test/utils/PwaManifest.test.ts` fails if a committed PNG stops
  matching the size `public/manifest.webmanifest` declares, if `index.html` stops linking the
  manifest, or if the `location = /manifest.webmanifest` block is removed from
  `frontend/nginx.conf`. The install story — and why there is a manifest but no service
  worker — is `frontend/README.md`.

## Key Context
- **Authentication**: OIDC via Authentik. `backend_rust/src/auth/` holds the flow
  (login, callback, session cookie, guard); `backend_rust/src/access.rs` is the
  single chokepoint every data route goes through. New `/api` routes must take
  `AuthedUser` and call a `require*` function — `bash backend_rust/scripts/check_access_gate.sh`
  fails the build if one does not. `AUTH_MODE=disabled` exists only in debug builds;
  the release image refuses to start without OIDC configuration.
- **API Prefix**: All routes are under `/api`.
- **Tax Logic**: `backend_rust/src/engines/tax_engine.rs` contains the core `TaxLotEngine` supporting `FIFO`, `LIFO`, and `HYBRID` (using `hybrid_threshold_days`) strategies.
- **Database**: Postgres, and only Postgres — there is no engine flag and no SQLite
  support in the crate. `DATABASE_URL` has **no default**: `main` refuses to start
  without it and names the variable (`main.rs`). In development that is
  `postgres://postgres@127.0.0.1:55432/prism`, the URL `backend_rust/scripts/dev-db.sh`
  prints; `start.sh` exports it if the environment does not already set one. Schema comes
  from `backend_rust/migrations/` via `sqlx::migrate!` at startup, not from any
  create-if-not-exists code. There is no `backend/` directory. The cutover procedure is
  `docs/postgres-cutover.md`. **`k8s/configmap.yaml` still ships a `sqlite:` DSN, and it is
  inert** — nothing applies anything in `k8s/`. No cluster has a `backend-config` ConfigMap or
  a `backend-secrets` Secret, and no cluster has the `investment-portfolio-manager` namespace
  these manifests name (measured 2026-11-27; see `k8s/README.md`). The live deployment is
  `apps/portfolio-prism` on **titan**, defined in the `k8s-titan` repo
  (`apply/50-apps/portfolio-prism/`), and it takes `DATABASE_URL` from the
  `portfolio-prism-secrets` Secret. The ordered cutover (database and Secret first, image
  last) is a rule about **that** manifest, not about `k8s/`; see the runbook and
  `docs/superpowers/specs/2026-11-14-postgres-gitops-followup.md`. The image itself no
  longer ships one: `backend_rust/Dockerfile` has no `DATABASE_URL` and no SQLite runtime
  dependency, so a container without an injected URL exits and names the variable.
- **Metrics Engine**: `backend_rust/src/engines/stats_engine.rs` computes the daily value
  series, cumulative **TWR**, portfolio value and beta-adjusted exposure. Volatility,
  Sharpe Ratio and Portfolio Beta are **not** computed — the response carries them as the
  constants `"0.0"`, `"0.0"` and `"1.0"` (`stats_engine.rs:108-110` and `:323-325`), and
  `stats_engine.rs:383` asserts the Sharpe is `"0.0"`. The correlation matrix is returned
  empty for the same reason. Do not write a test or a doc that treats those four as real
  measurements without changing the engine first.
- **Dates are ISO 8601 (`YYYY-MM-DD`), everywhere, built from UTC parts.** Use `formatDate` /
  `formatDateTime` from `frontend/src/utils/dates.ts`; `isoDate` in that module is the same
  value the report window sends the server. `toLocaleDateString()`, `toDateString()` and
  `new Date(x).toLocaleString()` are banned by a scan test
  (`frontend/src/test/utils/DateFormat.test.ts`), for two reasons. Locale output makes a printed
  tax statement read `11/09/2026` in one country and `09/11/2026` in another — and hardcoding
  `'en-US'` does not fix that, it just picks the winner. And the backend serialises a `DATE`
  column as `2026-10-01T00:00:00Z`, so formatting it in the browser's zone shows every user
  west of UTC their own transaction on the day before it happened. The suite pins `TZ=UTC`
  (`frontend/src/test/setup.ts`), which is why that shift is invisible to any test that does not
  set a zone deliberately — the date tests flip `process.env.TZ` to `America/Los_Angeles` and
  assert `getDate()` and `getUTCDate()` disagree. Timestamps print as `YYYY-MM-DD HH:MM` in
  UTC; a panel that prints them says "(UTC)" once in its header rather than on every row.
- **macOS Tip**: Use `127.0.0.1` instead of `localhost` for the API to avoid IPv6 resolution issues.

## Branching Workflow

- **Always create a new branch** for each feature, fix, or change. Never work on `main`.
- Name branches descriptively using the `type/scope` convention:
  - `feat/...` — new features or functionality
  - `fix/...` — bug fixes
  - `chore/...` — configuration, tooling, docs
  - `refactor/...` — code refactoring with no behavior change
- After finishing work, commit your changes. The user will create the PR and merge manually.

## Testing

- **Full gate list and the OIDC walkthrough**: `docs/auth-testing.md`. It is the
  entry point for verifying the auth work, including the two things CI cannot check
  (a real login, and whether the provider ends its own session on logout). Its §0 is the
  whole gate set in CI's order and it brings the database up first, because `cargo test`
  creates one real database per test and **panics** without `DATABASE_URL` — there is no
  file to fall back to and no in-memory mode. If §0 and the **Backend gates** bullet below
  ever disagree, the bullet below is what CI enforces.
- **Backend gates**, in the order CI enforces them. `build-and-test` runs every one but
  the last; `cargo build --release` is the `release-build` job:
  `sqlx migrate run --no-dotenv`, `cargo sqlx prepare --check -- --all-targets`,
  `cargo test`, `bash scripts/check_access_gate.sh`, `bash scripts/check_pricing_seam.sh`,
  `bash scripts/check_no_symbol_pricing.sh`,
  `bash scripts/check_backup_portability.sh`, `bash scripts/check_upload_path.sh`,
  `bash scripts/check_migrations.sh`,
  `bash scripts/check_sqlx_cache.sh`, `cargo clippy --all-targets`,
  `cargo build --release` — all from `backend_rust/`.
  **Five of the twelve need `DATABASE_URL`** — migrate, prepare, `cargo test` (which creates
  one real database per test, `src/test_db.rs`), `check_migrations.sh` and
  `check_sqlx_cache.sh`. `scripts/dev-db.sh` prints the URL to export. The five static
  gates do not read it, and neither do the two compiles: with no `DATABASE_URL` a
  `sqlx::query!` macro resolves from the committed `.sqlx/` prepare cache, which is also
  how `backend_rust/Dockerfile` builds with no database in reach.
  `check_migrations.sh` inspects a **database**, not `migrations/` — it passes just as
  happily against a stale schema — so it means something only after `sqlx migrate run` on
  a database nobody has touched since. In CI that is the service's own `prism`, empty
  until the migrate step. Until Task 9 landed, `check_migrations.sh` and
  `check_sqlx_cache.sh` ran in no job at all: they existed, they had proved they can
  fail, and nobody was watching. Both now fail rather than skip when their tool is
  missing (`check_sqlx_cache.sh` refuses if `sqlx` or `cargo-sqlx` is not on PATH).
  Five gate scripts have their own test — `check_access_gate.sh`
  (`tests/access_gate_test.rs`), `check_backup_portability.sh`
  (`tests/backup_portability_test.rs`), `check_upload_path.sh` (`tests/upload_path_test.rs`),
  `check_no_symbol_pricing.sh` (`tests/no_symbol_pricing_test.rs`) and
  `check_sqlx_cache.sh` (`tests/sqlx_cache_test.rs`) — each running the real script against a
  throwaway tree; a gate is only as good as the mutation that proves it can fail.
  `check_pricing_seam.sh` and `check_migrations.sh` have no test of their own.
  **Scope of the compile-time checking**: `src/` is checked against the schema at compile
  time; **`tests/` is not** — roughly 124 runtime `sqlx::query`/`query_as` call sites
  across 23 files still go to the server unprepared, so a wrong column in a test query
  is a run-time failure, not a compile error. Do not read "compile-time checked queries"
  as universal coverage.
- **Image build compiles from the prepare cache**: `backend_rust/Dockerfile` copies
  `.sqlx/` and sets `SQLX_OFFLINE=true` **in the builder stage only**, so `docker build`
  never reaches a database. That is only safe while `check_sqlx_cache.sh` runs in CI;
  unwire that gate and the image ships a binary built against a snapshot nobody checks.
  `migrations/` must stay in the build context too — `sqlx::migrate!` embeds it at
  compile time.
- **Provider smoke (no browser)**: `bash scripts/auth_smoke.sh` from `backend_rust/`,
  with `DATABASE_URL` (Postgres — `scripts/dev-db.sh` prints one; a `sqlite:` URL is
  refused) plus `OIDC_ISSUER`/`OIDC_CLIENT_ID`/`OIDC_CLIENT_SECRET`/`OIDC_REDIRECT_URI`
  set.
- **Local OIDC harness**: `docker-compose.auth-test.yml` with `.auth-test.env`
  (see `.auth-test.env.example`). Not validated — the authoring workspace has no docker.

## Roadmap / Current Focus
- **`asset_type` is unconstrained at the database.** `assets.asset_type` is `TEXT` with no
  `CHECK`. No engine *branches* on it, which is most of why that is tolerable — but not all
  of it: `tax_engine::calculate_lots` takes it and echoes it into every tax-summary
  response (`tax_engine.rs:797`, `:873`), so a junk value stored in the column is shown to
  the user even though nothing computes with it. It is constrained at the bundle boundary
  (`backup/mod.rs:452-455` and
  `docs/backup-schema/v1.json:6-15`), so a restore cannot introduce junk even today.
  Constraining it needs an inventory of live values first: `SELECT DISTINCT asset_type FROM
  assets` across real databases, because a `CHECK` written from the enum in the bundle schema
  rather than from what is actually stored would refuse rows on migration and take the app
  down at boot (`sqlx::migrate!` runs at startup). Contrast `transactions.type`, which got a
  `CHECK` in `0002` only after the same question was answered — and which still refuses to
  rewrite anything it does not recognise. Do not treat that migration as a template to copy
  without doing the inventory.
- **`assets (portfolio_id, upper(symbol))` is unique as of `0006`; `isin` is not.** Asset
  identity inside a portfolio used to be software-only — `services::assets::insert` and
  `agent::staging::resolve_asset` each `SELECT`ed the uppercased symbol and `INSERT`ed if
  absent, with a window in the middle and no constraint underneath, so two concurrent writers
  could both store a row for one symbol and split its cost basis. `0006_asset_symbol_unique.sql`
  adds `uq_assets_portfolio_symbol` and refuses to apply if the live data already violates it,
  so **run `backend_rust/scripts/audit_asset_symbols.sh` before the deploy that carries it** —
  `sqlx::migrate!` runs at startup, so a migration that raises is a crashloop with the reason
  in a container log. Two things to keep in mind here:
  - **The index is on `upper(symbol)`, and the lookups were changed to match it**
    (`upper(symbol) = $2`, not `symbol = $2`). An index on the bare column would enforce a
    different rule than the code applies and would still admit `aapl` beside `AAPL`.
    `check_migrations.sh` pins the exact expression for that reason.
  - **Do not normalize `assets.symbol` in a migration.** The symbol is the user's label, and
    `uq_assets_portfolio_symbol` is on `upper(symbol)` — so a rewrite changes what the user
    reads and can collide with another asset under that index, which is a boot-time failure
    rather than a tidy-up. The detach-on-rename hazard that first motivated the rule is
    history: `historical_prices` was keyed by the symbol string (`PRIMARY KEY (symbol, date)`,
    read back via the asset's symbol in `stats_engine.rs`), so a rewrite silently emptied a
    chart. Closes are keyed by `asset_id` now and `stats_engine.rs:150` passes it. `0006` step
    (2) explains the original reasoning at length and deliberately does nothing. The same
    reasoning applies to any future `isin` index, which is still unconstrained and whose
    existing collisions the audit script reports without fixing.
  - **Restore now refuses a bundle that puts one symbol in one portfolio twice**, naming the
    asset path (`backup::validate`, "duplicate symbol"). Before the index such a bundle
    restored and left a split cost basis; after the index alone it would have been a 500 from a
    raw violation mid-transaction. Consequence worth knowing: `backup/detail.rs`'s
    `duplicate_symbol` flag now has **one** producer, `detail_from_bundle`. The `owned_detail`
    half was deleted because `0006` makes it unreachable, not because it was in the way.
- **An identity change invalidates the price cache; a pair that cannot be resolved clears
  both.** `asset_prices` is keyed by `asset_id`, so closes fetched under the old
  `provider_symbol` survive an ISIN/venue edit and are served as the new listing's history —
  permanently for a closed historical window, because the freshness rule sees the old rows.
  `update_asset` and `--reresolve-identity` delete the asset's `asset_prices` in the same
  transaction when the symbol changes; a changed pair that resolves to nothing also deletes
  `asset_pricing_identity` (otherwise `known_identities` would hand the stale symbol to every
  tenant for the new pair). Do not add an identity write without the matching invalidation.
  Two readers exist for the same reason: `get_historical_prices` answers a **single-date**
  reader (a fresh tail is enough) while `get_historical_prices_covering` requires the window's
  head too; `stats_engine` is the only covering caller, because a one-row cache (the
  create-time `priceability` probe writes exactly that) must not be reported as a year of
  zeros.
- **Postgres cutover, the deferred half**: the application side is merged (engine, tests,
  gates, runbook). The cluster side is
  `docs/superpowers/specs/2026-11-14-postgres-gitops-followup.md` — a CNPG `Database`,
  `DatabaseRole` and Secret in the `k8s-titan` repo, applied **in that order** before the
  image rolls, because the build refuses to start without `DATABASE_URL` and `replicas: 1`
  with `Recreate` turns a badly ordered apply into an outage — but `k8s/app-deployment.yaml`
  declares no `spec.strategy`, so confirm `.spec.strategy.type` on the live deployment
  before the apply rather than assuming which rollout behaviour you are about to cause. The
  data procedure an operator follows on the day is `docs/postgres-cutover.md`.
- **Stock dividends have no transaction type**: `KNOWN_TRANSACTION_TYPES` is `BUY`/`SELL`/`SPLIT`, so
  shares received for free can only be encoded as a zero-cost `BUY`. That is correct data, not a
  missing field. The write path no longer accepts an invented type — `models::TxType` refuses any
  other spelling, `0002`'s `CHECK` backs it up — so adding one is deliberate work: the enum, the
  constant, the `CHECK`, and a new bundle version (`v3`; `v2` shipped with asset identity and `v1`/`v2`
  are accepted forever). Write-up and the basis question the product must not answer by itself:
  `docs/roadmap/stock-dividend-transactions.md`, tracked as #106.
- **Multi-Currency Support**: Implementing asset currency tracking and exchange rate conversion for tax and stats (see `docs/implementation_plan.md`).
