# Postgres cutover runbook (application side)

The procedure for the day. It is spec §11 of
`docs/superpowers/specs/2026-11-14-postgres-only-design.md` written out with the commands
runnable, and it covers **the data**. The infrastructure half — the CNPG `Database`, the
`DatabaseRole`, the Secret, and the order the manifests go in — is
`docs/superpowers/specs/2026-11-14-postgres-gitops-followup.md`, and step 4 below cannot
start until that document's ordering has been followed.

Read the whole thing before you start. Step 1 is a stop condition, step 5 is the point of no
easy return, and step 2 contains the one thing this procedure knowingly loses.

## Known limitations — read these before you trust anything below

**The orphan audit has been run against the real production file, and it exited 2.** The earlier
limitation — that no run had ever touched a real `portfolio.db` — was retired on 2026-11-15, and
what the real run produced was not a clean `0`. Against a `kubectl cp` copy of the live file
(45,056 bytes) it printed:

```
orphan transactions         : 0
orphan assets               : 0
portfolios, owner missing   : 0
AUDIT ERROR: query failed against /tmp/pp.db: no such column: s.asset_id
```

Exit **2**. The three checks that ran found nothing; the fourth — `split_sync` rows whose asset is
gone — never executed, because the deployed schema has no column by that name. Production was
running `v0.0.6-M5`, whose `split_sync` is `symbol TEXT PRIMARY KEY, last_synced_at DATE`. The
per-asset rekey that added `split_sync.asset_id` arrived in #57, which is **not** an ancestor of
`v0.0.6-M5`. The script assumes a schema newer than the one a live M5 deployment writes.

*What that exit code means.* Exit 2 is “the audit could not run”, not “the data is bad”. Do not read
it as a clean result and do not repair it by editing data. If your source file is M5-era, look at the
shape and run the missing check by hand:

```
sqlite3 /path/to/dst.db '.schema split_sync'
# symbol-keyed, i.e. no asset_id — the equivalent orphan check for that shape:
sqlite3 /path/to/dst.db "select s.symbol from split_sync s
  left join assets a on a.symbol = s.symbol where a.symbol is null;"
```

*What retires this:* a script that branches on `PRAGMA table_info(split_sync)` and checks the shape
it actually finds, or a source file already on the post-#57 schema. The script has **not** been
changed, so this limitation stands for any future cutover from an M5-era file.

*The earlier synthetic rehearsal, for the record.* One synthetic file (`clean.db`, 28,672 bytes:
one user, one
portfolio, one asset, two transactions, no `historical_prices`, no `split_sync`) and three
mutations of it, each run for real. The clean file printed all four orphan counts at `0`,
`portfolios, no owner : 0`, the six-row row-count block, then `No orphans. Safe to export.`
and exited **0**. The mutated file (one transaction pointing at asset 99, one asset named
`GONE` pointing at portfolio 99) printed `orphan transactions : 1` with the offending row
(`transaction 3 points at asset 99`) and `orphan assets : 1` with `asset 9 (GONE) points at
portfolio 99`, then the stop text, and exited **1**. A text file that is not a database, and
a path that does not exist, each exited **2** naming what was missing. Those are the three exit
codes — the contract, proven on a file the contract was invented for.

**`docker-compose.auth-test.yml` has never been run by anyone.** The workspace it was written
in has no container engine, so the file is unexecuted configuration, and the Postgres cutover
edited it anyway (its `DATABASE_URL` is now a required variable). Nothing about it is
verified, including whether it starts at all.

*What retires this:* one successful `docker compose -f docker-compose.auth-test.yml --env-file
.auth-test.env up --build` that reaches `http://localhost:8080/auth/login`, anywhere, by
anyone. Until then the OIDC harness that *is* exercised is `backend_rust/scripts/auth_smoke.sh`
against a local backend, and the browser half of `docs/walkthrough.md` §1–§2 has to be done
against a real deployment.

## Execution record — 2026-11-15, `portfolio.titan.arrieta.eu`

This runbook has now been executed for real. What it found was that there was nothing to migrate.

| step | what actually happened |
| --- | --- |
| 1 audit | Run against a `kubectl cp` copy of the live `portfolio.db`. **Exited 2** on a schema assumption — see the limitation above. The three checks that ran were clean. |
| 2, 2b export, preview | **Not exercised.** The source was empty: `portfolios 0, assets 0, transactions 0, historical_prices 0, split_sync 0, users 2`. |
| 3 stop writes | **Not exercised.** With nothing to export there was no window to freeze. |
| 4 deploy | **Executed, by GitOps rather than `kubectl`.** CNPG `Database` + `DatabaseRole` in k8s-titan #296; image roll and inline `DATABASE_URL` removal in #297. The deployment is `Recreate` with one replica, so the SQLite pod went away before the Postgres pod started; unavailability was the pod swap, about three minutes including the Flux sync. |
| 5 restore | **Not exercised** — no bundles existed. |
| 6 verify counts | **Not exercised as a comparison.** What was checked instead: the backend reached `Rocket has launched`, which `main.rs:65,74` permits only after a successful `db::connect` **and** a successful `sqlx::migrate!`, and `/api/portfolios/` answers 401 rather than 500. |
| 7 keep the PVC | **Done.** The PVC, its mount and its restic schedule are untouched; reverting the k8s-titan flip restores M5 with the file it never lost. |

The two users in the source were the `local`/`bootstrap` placeholder and one Authentik identity.
Neither was carried over: `ensure_bootstrap_owner` inserts the placeholder at startup and the
identity reappears on first login. That is the entire data path this cutover needed.

**The generalization to avoid:** an empty source made steps 2, 2b, 3, 5 and 6 unnecessary here. It
does not make them unnecessary for a deployment that has data. Those steps are still unrehearsed
against a populated file.

## Migrations: what is actually true about them

Written 2026-11-24 during the review of PR #77, because three claims about these migrations
were wrong in three different directions and two of them were in migration files that cannot
now be edited.

### Every migration here is atomic — including `0005`

`0005_split_index_case_insensitive.sql` carries a comment saying its `DROP INDEX` / `CREATE
INDEX` pair "is not atomic" and that this is tolerable only while the deployment is one
replica with `Recreate`. **That is false, and the correction lives here rather than in the
migration because the migration is checksum-locked** (see below).

sqlx wraps each migration in a transaction unless the file's first line is `-- no-transaction`
(`sqlx-core::migrate::source::MigrationSource::resolve_blocking`), and `sqlx::migrate!` uses
that same resolver. No migration in `migrations/` carries the marker. Measured on a scratch
database: with `uq_assets_portfolio_symbol` dropped inside an open transaction that then
slept, a concurrent `INSERT` of the colliding symbol was still blocked after 4005 ms and
proceeded only when the drop committed. `DROP INDEX` takes `ACCESS EXCLUSIVE` on the table,
so there is no window at one replica or at ten.

What is true instead: the rebuild holds that lock for the duration of the `CREATE UNIQUE
INDEX`, so on a large table it blocks writes for that long. That is the constraint worth
knowing, and it is a sizing question, not a correctness one.

### Do not edit an applied migration

sqlx stores a checksum per applied migration in `_sqlx_migrations` and refuses to start when
a file no longer matches. The live database applied `0001`–`0006` on 2026-11-15, so **every
file in `migrations/` is frozen** — fixing a comment in `0005` is not a docs change, it is an
outage at boot. Corrections go in this runbook. That also rules out the tidy-up the review
suggested (folding `0005`'s steps into `0002` to make the rebuild one statement): correct in
theory, impossible in place.

### Pre-flight audits, and where to run them

`0002`–`0006` and `0008` all have shapes that refuse to apply to data that violates them,
and `sqlx::migrate!` runs at startup — so a migration that cannot apply is a pod that does not
boot, discovered after the rollout. Three scripts exist to catch that before the apply:

| Script | Guards | Exit codes |
| --- | --- | --- |
| `backend_rust/scripts/audit_transaction_types.sh` | `0002`'s `CHECK` on `transactions.type` | `0` clean, `1` rows would be refused, `2` cannot tell |
| `backend_rust/scripts/audit_asset_symbols.sh` | `0006`'s `uq_assets_portfolio_symbol` | `0` clean, `1` duplicates found, `2` cannot tell |
| `backend_rust/scripts/audit_price_keys.sh` | `0008`'s price backfill, which raises when two spellings of one asset or pair disagree on a close. It ships in the same startup as `0009`, which drops `historical_prices` — so it must be run against a database that still has that table, i.e. before this deploy, and afterwards it exits `2` on purpose. **It needs `sqlx` on `PATH` and a role that can `CREATE DATABASE`** (it applies `0008` to a throwaway copy); on CNPG that is the admin role, not the app role. **Save its full output**: the orphan and near-miss counts it prints are the last record of rows `0009` destroys | `0` report complete (a disagreement is listed, not failed), `2` cannot tell |

**None of them can run inside the backend pod.** The runtime image is `debian:bookworm-slim` with
`ca-certificates` and nothing else — there is no `psql` in it. Run them from a host that can
reach the database, with the DSN taken from the Secret the deployment already uses:

```sh
# The URL the application itself is using, not one you assemble by hand.
kubectl -n apps get secret portfolio-prism-secrets -o jsonpath='{.data.DATABASE_URL}' | base64 -d
export DATABASE_URL="<that>"

# psql is not installed here either; nix-shell provides it transiently.
nix-shell -p postgresql_18 --run 'bash backend_rust/scripts/audit_asset_symbols.sh'
nix-shell -p postgresql_18 --run 'bash backend_rust/scripts/audit_transaction_types.sh'

# The price audit is not one of those two: it copies the database and runs 0008 on the copy,
# so it needs `sqlx` and a role that can CREATE DATABASE. Use an admin URL, not the app's,
# and keep the whole output — it is the last record of what 0009 drops.
export DATABASE_URL="<the CNPG admin URL for this cluster>"
nix-shell -p postgresql_18 sqlx-cli --run 'bash backend_rust/scripts/audit_price_keys.sh' | tee audit_price_keys.txt
```

If the database is only reachable from inside the cluster, port-forward first
(`kubectl port-forward svc/<cnpg-service> 5432:5432`) and point `DATABASE_URL` at the
forwarded port. All three exit `2` when they cannot answer — treat that as "unknown", not
as "clean".

### Re-resolving an existing database is not one of these

Re-resolving what a database already holds is `--reresolve-identity --apply`, not a walk of the
import preview. The preview caps at 100 rows per request, so a paced HTTP walk would reach
nginx's timeout long before it reached the end of a real asset population; the command has no cap
and reads the table before the provider. It is a flag on the binary, so unlike the audits above it
runs where the binary is — `kubectl exec` into the pod and pass the flag, with `DATABASE_URL`
already in the environment. It is checked before configuration, so the pod having no OIDC
configuration does not stop it. Dry run is the default: `--apply` writes.

`--apply` also deletes an asset's cached closes when the resolved provider symbol differs from
its label (`clear_prices`), so after a restore that carried prices it discards them and
refetches; for a delisted symbol that refetch cannot succeed, so keep the priced bundle until
the new closes are confirmed and check `asset_prices` afterwards.

### Rolling back past `0006` is not a clean operation

`0006_asset_symbol_unique.sql` deliberately does **not** rewrite `assets.symbol`, because
`historical_prices` was keyed by the symbol string and a rewrite would have silently detached
price history. The write path changed to match: `main` looked an asset up case-sensitively
(`api_routes/transactions.rs`, `AND symbol = $2`) and the branch looks it up with
`upper(symbol) = $2` (`services/assets.rs`).

So after `0006` has been applied, rolling the **image** back to a pre-`0006` build while
keeping the database is unsafe: a row stored as `auditdup` is invisible to the old binary's
case-sensitive lookup, so the old code tries to insert a duplicate and dies on the raw index
violation (a 500) where it used to write a silent duplicate. `audit_asset_symbols.sh`'s
"rows in a spelling the write path never produces" count is exactly the set at risk.

Rolling back means one of:

1. **Roll the image and the database together** — restore the pre-`0006` dump. This is the
   only fully clean option, and it loses writes since the dump.
2. **Roll the image only, and accept the constraint violations** — safe only if the audit
   script reports zero mixed-case collisions, because then there is no row the old lookup
   cannot see.

There is no in-place downgrade migration, and writing one would mean rewriting `symbol`, which
is the thing `0006` refused to do on purpose.

### The frontend-before-backend order, and how to actually get it

The staged-batches work needs the frontend image to roll before the backend image (the new
panels call routes an old backend does not have; the reverse order only degrades two panels
into an error message). The committed procedure did not achieve that: images publish only
from `release.yml` on a `v*` tag, one release run pushes `:latest` for **both** at the same
moment, and `k8s/app-deployment.yaml` pins the frontend to `:latest` while pinning the
backend to a digest.

The order is therefore something an operator does, not something the pipeline does:

1. Tag and release, which publishes both images.
2. Update the deployment's **frontend** tag first and apply. The backend is digest-pinned, so
   it does not move.
3. Confirm the new panels load against the old backend and degrade cleanly.
4. Update the backend digest and apply.

If you would rather the pipeline do it, the change is to pin the frontend to a digest too —
at which point nothing rolls by itself and step 2 above is the whole procedure either way.

## What you need

- **The SQLite file the running app uses.** In production that is the file mounted at
  `/app/data/portfolio.db` in the backend container; in development it is `portfolio.db`
  in the repository root. Step 1 audits **a consistent copy** of it, made with
  `sqlite3 … .backup` and not with `cp` — see step 1, which is the procedure. Keep the
  original. Everything in step 1 runs against that copy, never against Postgres.
- **`sqlite3` on the machine doing the audit.** Not on the Postgres host — on the machine
  holding the file. If `sqlite3` is missing the audit exits **2** and says so; it refuses
  to be skipped.
- **A Postgres instance** (18.x — `backend_rust/migrations/` is written against 18) with a
  role that can `create` in its own database, and a `DATABASE_URL` reachable from the app.
- **The Postgres build of the image.** A pre-cutover image still has
  `ENV DATABASE_URL=sqlite:///app/data/portfolio.db` baked in; the current build has no
  default at all and refuses to start without `DATABASE_URL`. That refusal is the safety
  property step 4 depends on: a misconfigured cutover produces a pod that exits on its
  configuration check rather than one that silently opens an empty file database.
- **A logged-in identity for every portfolio you are exporting.** The export route is
  authenticated and scoped like every other `/api` route (`src/access.rs`); there is no
  operator-wide export. If a portfolio has no owner, no user can export it — the audit
  prints those rows for exactly that reason.

## The steps

The order is **audit → export → preview → stop writes → deploy → restore → verify → keep the
rollback path**. It is not the order you might guess, and the reason is mechanical: the export
and the preview are both HTTP routes, so an application that has already been scaled to zero
cannot serve either. Freeze before the restore, not before the export.

### 1. Audit for orphans — a stop condition

**The input is a consistent copy of the SQLite file, and nothing else.** Not the live file,
not a `cp` of the live file. A hot `cp` of a rollback-journal database can catch the writer
mid-transaction and produce a file that is quietly torn, and an audit of a torn file reports
whatever it happens to read. Make the copy the way SQLite says to make one:

```bash
sqlite3 /path/to/src.db ".backup /path/to/dst.db"
sqlite3 /path/to/dst.db 'PRAGMA integrity_check;'   # must print `ok`
```

Getting the file out of the container is the awkward half, because **the Postgres image no
longer ships `sqlite3`** — there is nothing to link it against any more, so you cannot
`kubectl exec` into the pod and run `.backup` there. Copy the raw bytes out first, then make
the consistent copy on the machine that has `sqlite3`:

```bash
# `backend` is the container that holds the file. The pod has two containers and `frontend`
# is listed first, so `-c backend` is not optional: without it `kubectl cp` runs its `tar` in
# the frontend container, which has no `/app/data`.
POD=$(kubectl -n investment-portfolio-manager get pod \
  -l app=investment-portfolio-manager -o jsonpath='{.items[0].metadata.name}')
kubectl -n investment-portfolio-manager cp -c backend "$POD":/app/data/portfolio.db ./raw-portfolio.db
sqlite3 ./raw-portfolio.db 'PRAGMA integrity_check;'   # `ok`, or the copy was torn: re-copy
sqlite3 ./raw-portfolio.db ".backup ./dst.db"
bash backend_rust/scripts/pre_cutover_audit.sh ./dst.db
```

`kubectl cp` is a plain file copy — it shells out to `tar` inside the container, which the
Debian-slim runtime image has — so the `integrity_check` between the two steps is not
ceremony: it is the only thing that tells you the raw copy survived the trip intact. If it
prints anything but `ok`, copy again, at a quieter moment. Check the deployment's
`volumeMounts` for where the file actually sits: `k8s/app-deployment.yaml` mounts the PVC at
`/app/data` in the `backend` container, and the PVC is named `postgresql-db-pvc` despite
holding the file database, which is a name that will mislead you if you go looking for the
volume by claim name instead of by mount path. In development the file is already on a machine
with `sqlite3`, so the first block is the whole procedure.

The script is read-only and its queries carry a 5 s busy timeout, so it is safe to run while
something is still writing — but by now you are auditing a static copy, and that timeout is
insurance rather than the plan.

Every count in the orphan section must be 0. A non-zero count is a stop condition: the
bundle cannot represent a row whose parent is gone, so it will be dropped without the
export reporting anything. Repair or accept the loss in writing before continuing.

The exit code is the contract, and the runbook branches on it:

| Exit | Meaning | What you do |
| --- | --- | --- |
| **0** | No orphans **in the file you were pointed at**. A `0` only means something if the input was the consistent copy from step 1: a hot `cp`, the live file, the wrong file, or a stale copy from before someone repaired something all produce a `0` that proves nothing (see *Known limitations* above). | Export, and continue. |
| **1** | Orphans found. **Stop.** The export will not carry these rows and the restore will not reject them, so nobody downstream ever learns they were missed. Repair them in SQLite — reparent each row, or confirm it is meant to be gone and delete it — then re-run and proceed only on 0. |
| **2** | The audit could not run: no argument, no `sqlite3`, an unreadable file, a file that is not a database, or a database that is not this app's schema. **Also a stop, but a different one.** You pointed the script at the wrong thing. Do not "fix" this by cleaning data; fix the command. |

One exit-2 branch needs its own sentence, because the script's own advice for it is out of
date. If it reports that the `portfolios` table has no `owner_id` column, the file predates
the ownership work and has never been opened by a backend that added it. **The current
backend cannot add it: it is Postgres-only and will not open a SQLite file at all.** Run
*the pre-cutover image* — the last build that still speaks SQLite — against a copy of the
file once, let it add the column and backfill owners, and then audit that copy. Never
against the original: the backfill writes.

**Record the numbers.** The script prints the four orphan counts, then a row-count block
(`users`, `portfolios`, `assets`, `transactions`, `historical_prices`, `split_sync`).
Save the whole output to a file — step 6 compares against it, and once the SQLite PVC is
retired in step 7 there is nothing left to re-run it against. Because the audit now runs
*before* the export, those counts are a lower bound rather than the target; step 6 says what
to compare them against.

Two things the script tells you and the runbook has to act on:

- **`portfolios, no owner` is printed as informational and is not part of the exit code** —
  but an unowned portfolio is exactly as unexportable as an orphan, because the export
  carries only portfolios the caller is authorised for and an unowned row is nobody's.
  Assign them an owner in SQLite *before* the export. Step 4 explains why nothing on the
  Postgres side can fix this after the fact.
- Expect findings on `portfolios.owner_id` and `split_sync.asset_id`. Those are the two
  relationships SQLite never enforced (one added by a bare `ALTER TABLE`, one declared with
  no foreign key at all); `assets.portfolio_id` and `transactions.asset_id` were already
  enforced.

### 2. Export every portfolio — while the app is still serving

For each owner, with `include_prices=1`, and store the file **outside the cluster**. It is
the only copy that matters.

**`include_prices=1` is the difference between a recovery bundle and one that loses the
charts.** A bundle exported without it carries no `prices[]`, and a reimport from it writes
no closes at all — so the rollback ("drop the database, deploy, reimport the last bundle")
comes back with every chart empty. For a symbol the provider still serves that is a wait;
for a delisted one it is permanent, because no provider will ever answer for it again and
no other copy exists. The restore side is the other half of the same fact, and it is in
step 5: the closes only land if the target has `BACKUP_ALLOW_PRICE_RESTORE` set as well.

**Say this out loud before you do it: a write that commits after the export's snapshot is
taken and before step 3 stops writes is in no bundle, and nothing will ever report it.** A
trade saved in that window is gone from the migrated data, the user will notice it gone, and
the person who was told the export was safe will then believe nothing else in this document.
It is accepted, not overlooked — the alternative is freezing writes before the export, and
the export cannot run against a frozen deployment. So: do it at low traffic, keep the window
short, tell the users it exists, and if the window is genuinely not acceptable, export again
after step 3. A frozen source exports a bundle that is exactly current, and that second
bundle is the one to restore.

What the snapshot actually is: every read the export issues runs inside **one transaction
that writes nothing** — `BEGIN READ ONLY ISOLATION LEVEL REPEATABLE READ` on this build
(`backup::export::EXPORT_ISOLATION`), and one deferred read transaction on the pre-cutover
SQLite build that is still serving on the day. Either way the bundle is one snapshot, not a
sequence of them, and a commit that lands while it is being read is simply not in it. On the
SQLite source there is a second effect worth knowing: a read transaction holds a `SHARED`
lock, so a writer trying to commit mid-export waits behind it and either lands after the
export finishes — putting itself in the lost window above — or times out and is refused. It
is not silently lost; the user is told.

```bash
curl -sS --cookie "pp_session=$PP" \
     -o "bundle-$(date +%F).json" \
     'http://localhost:8000/api/backup/export?portfolio_ids=1,2,3&include_prices=1'
```

- `portfolio_ids` is required and may appear only once (a comma-separated list). Asking
  for a portfolio you are not authorised for is a `404`, not a partial bundle.
- `include_prices=1` needs nothing special on the **export** side; the
  `BACKUP_ALLOW_PRICE_RESTORE` flag gates the *restore*. The web UI only offers the
  *Include price history* tick when `/api/backup/capabilities` reports
  `allow_price_restore`, which is why the flag is often described as an export concern.
- A bundle over `MAX_BUNDLE_ROWS` (50,000) or `MAX_BUNDLE_BYTES` (8,388,608) is refused
  with a `422` **after** every read has happened — the caps are checked on the built
  bundle. A tenant that big exports portfolio by portfolio.
- Check the file before you trust it: `format` is `portfolio-prism-backup`,
  `schema_version` is `1`, `quantity`/`price`/`fee` are quoted strings, and every
  portfolio you ticked is present. `docs/walkthrough.md` §3 has the one-command version.

### 2b. Preview every bundle now — before you stop writes

This step exists because step 5 previews the bundles *after* the freeze, and by then a
refusal costs the whole window.

Run it against the still-serving deployment, with the same `$PP` step 2 used — that cookie is
still valid here, and step 5 is where it stops being one (see step 5 for why a stale cookie on
the new instance is worse than a 401). If you would rather not put a large upload through the serving instance, run
it against a scratch backend pointed at a throwaway Postgres database instead; in `mode=copy`
a preview writes nothing either way.

```bash
for f in bundle-*.json; do
  curl -sS -X POST --cookie "pp_session=$PP" -H 'Content-Type: application/json' \
       --data-binary "@$f" \
       'http://localhost:8000/api/backup/preview?mode=copy' \
       -w "  <- $f\n"
done
```

**Why this cannot wait for step 5.** `preview` is the only validator a bundle gets. In
`mode=copy` `plan_for` issues **zero queries** — there is nothing to count — and validation
happens before the first read, so a preview costs nothing and touches nothing. It is the only
place these surface:

- a numeric a Python-era writer stored in scientific notation. `1e-05` is a perfectly good
  SQLite `REAL` and `Decimal::from_str_exact` refuses it, so the row is only rejected when
  something tries to read it back as a decimal;
- an `asset_type` outside `KNOWN_ASSET_TYPES`, or a transaction `type` outside
  `KNOWN_TRANSACTION_TYPES`;
- a `date` that is not RFC 3339, or a price `date` that is not `YYYY-MM-DD`;
- a currency that is not three characters, a blank name or symbol, an invalid ISIN, a
  duplicate `ref`, a SPLIT with a non-positive quantity or price, or two SPLITs for one
  asset on one UTC day.

Every one of those is a `422` naming the path, and every one of them is a **`422` you would
rather have now**. As written without this step, one legacy row anywhere in one bundle turns
the cutover into a rollback after the site is already down — step 5's restore is one
transaction, so nothing is half-written, but the downtime is real and the repair has to
happen in SQLite and then be re-exported.

A `422` here is repaired in the source file and re-exported, which is cheap while the app is
serving and expensive after it is not. Do not accept "we will find out on the day".

### 3. Stop writes

Scale the SQLite deployment to zero, or put it in read-only mode. From here the source cannot
move, which is what makes step 6's comparison mean anything: two snapshots taken at
different moments are not one consistent backup, and this is the moment that makes the
bundle's moment the last one.

Note what you have now accepted, in one line, in the record: the writes between step 2's
snapshot and this step. If there are none — low traffic, no users online — say so; if there
are some, they are listed by comparing the bundle against the source copy you took in *What
you need*, and each one is either re-entered by hand after the cutover or accepted in writing.

This is also the start of the app's downtime. Everything between here and step 5 is time the
site is not serving, so rehearse it.

### 4. Deploy Postgres and start the Postgres build against an empty database

This is where the other spec takes over:
`docs/superpowers/specs/2026-11-14-postgres-gitops-followup.md` has the `Database`,
`DatabaseRole`, Secret and the ordering, and the ordering is not optional — with
`replicas: 1` and a `Recreate` rollout, an image that rolls out before its `DATABASE_URL`
exists is a crash-looping app with no serving replica. (Confirm the strategy on the live
deployment before the apply; see *What changed in the manifests* for why that is a check and
not a given.)

`sqlx migrate run` creates the schema; the app also runs the embedded migrations at
startup (`sqlx::migrate!`), so a correctly configured pod migrates itself before it serves
anything. The migrations live in `backend_rust/migrations/`, so `sqlx migrate run` has to be
told where to look — run it from `backend_rust/`, or pass `-m`:

```bash
cd backend_rust
sqlx migrate run --database-url "$DATABASE_URL"   # idempotent
psql "$DATABASE_URL" -c 'select version, description from _sqlx_migrations order by version'
```

**Nothing else goes here, and `BOOTSTRAP_OWNER_SUBJ` in particular is inert at this step.** It
transfers portfolios that are *already* in the database the backend is opening and have no
owner, and this database is empty — it has no rows to transfer. The unowned portfolios are the
SQLite ones, and they never arrive: the export cannot carry a portfolio nobody owns, which is
what step 1's `portfolios, no owner` line is for. Assign those owners **in SQLite, before the
export**, and leave this variable unset on the cutover. If some other deployment's Postgres
database genuinely holds orphaned portfolios, `docs/auth-testing.md` §6 explains the
one-way transfer; that is a different procedure from this one.

### 5. Restore

**Sign in to the new deployment first, once per owner, and mint a fresh `$PP` for each.** The
cookie you used in steps 2 and 2b is not a row in any table — it is a stateless signed cookie
holding `{uid, tv, exp}`, keyed by `ROCKET_SECRET_KEY`, and the cutover apply changes
`DATABASE_URL`, not that secret. So the old cookie still *decrypts* on the new instance, and
what happens next depends on whether the new `users` table happens to carry a row with that
`uid` at a matching `token_version`: it either 401s, or it **authenticates you as whoever that
row is**. The second outcome is the reason this is an instruction and not a nicety — a stale
cookie on a fresh database is not reliably refused, and a restore is scoped to the caller. Do
not reason about it as "the new instance has never seen my cookie, so it will refuse"; rotate
the secret with the cutover if you want refusal rather than surprise. There is no
operator-wide restore either — `restore` is scoped to the caller like every other
`/api` route, so the identity that restores a bundle is the identity that will own every row
in it. Per owner, therefore: sign in, mint `$PP`, restore that owner's bundle, repeat. Do not
restore several owners' bundles under one session; that hands every portfolio to the first
caller.

Preview again here if anything changed since step 2b — the preview is free, and it is the
same call. Then restore with `apply_prices=true` and `BACKUP_ALLOW_PRICE_RESTORE=1`.

**Both halves are needed, and they fail differently.** With `apply_prices=1` and the flag
off, the restore is a `422` (`PricesDisabled`) and writes nothing — loud, and the bundle is
still good. Omitting `apply_prices` is the quiet one: the restore answers `200`, writes
every portfolio, asset and transaction, and writes **no closes at all**, which is the step-2
mistake surfacing at the end of the window instead of at the start. A bundle that carried
prices restores none of them if either half is missing.

The flag is off by default because a restore that writes closes writes the restored
portfolio's price history: `asset_prices` is keyed by `asset_id`, so those rows are the
caller's own, but they are still history the caller did not record — whatever closes the
bundle's author typed become the chart and the dated reports. The backend prints a `WARN` on
every start with it on; that warning is the flag working.

**Where the flag goes, and what it costs.** It is deliberately absent from
`k8s/configmap.yaml`, so the deployed app has it off, and it is not a Secret value either —
the Secret carries `DATABASE_URL`. It is a plain container environment variable, so it lives
in `k8s/app-deployment.yaml` (or in the ConfigMap the deployment consumes, if you would
rather the value sit with the other configuration). Setting it and unsetting it are **two
rollouts**, and with the rollout strategy of step 4 each one is an interval with no serving
replica. Two rollouts inside the downtime window is the most expensive place in this
document to spend them.

The cheap ordering is to fold the flag into the rollouts you are already doing: put
`BACKUP_ALLOW_PRICE_RESTORE=1` in the Postgres rollout at step 4 — the app is not serving
anyone yet, so the flag costs nothing while the site is down — do every restore in step 5,
and remove the variable in the first rollout *after* the site is serving again. That is one
rollout, outside the window, instead of two inside it. Whichever order you pick, say which
in the record, because a deployment left with the flag on is a standing warning in the logs
that nobody remembers why they set.

```bash
# preview: the promise the restore has to keep
curl -sS -X POST --cookie "pp_session=$PP" -H 'Content-Type: application/json' \
     --data-binary @bundle-YYYY-MM-DD.json \
     'http://localhost:8000/api/backup/preview?mode=copy'
# restore
curl -sS -X POST --cookie "pp_session=$PP" -H 'Content-Type: application/json' \
     --data-binary @bundle-YYYY-MM-DD.json \
     'http://localhost:8000/api/backup/restore?mode=copy&apply_prices=1'
```

`mode=copy` is the cutover mode: it allocates fresh ids and overwrites nothing. `mode=replace`
deletes everything the caller owns first — on the day, with a bundle that is the whole
record, that is what you want **only** if the target already holds rows you mean to throw
away. The restore is one `SERIALIZABLE` transaction: a bundle that fails on row 201 leaves
the database exactly as it was.

**Compare the counts, but compare the right pair.** The preview reports `insert` and
`prices`; the restore reports `inserted` and `prices_inserted`. They are not four numbers
measuring one thing, and two of them are expected to disagree:

- **`insert` vs `inserted` must agree.** Both count the rows the bundle owns — portfolios,
  assets, transactions. `plan_for` counts them off the bundle and `apply` counts them off
  the inserts it made, and there is no `ON CONFLICT` on any of them. A difference here is a
  defect in `plan_for` versus `apply`, not a rounding error.
- **`prices` vs `prices_inserted` differ for a designed reason, and only that reason
  matters.** `plan_for` reports `bundle.prices.len()` — how many bars the file carries.
  `apply` reports `rows_affected` from inserts into `asset_prices`, written once per **asset
  it is creating** whose label matches the row's `symbol`, `ON CONFLICT (asset_id, date) DO
  NOTHING`. The cutover mode is `copy`, so every asset is new and every `(asset_id, date)` is
  new: `prices_inserted` is the file's rows times the assets holding each label — one per row
  for a bundle carrying one asset of each symbol — and re-posting the bundle reports the same
  number again rather than `0`, because the second restore allocates its own assets. A `0`
  there means no restored asset held the label, which the preview warns about by count; the
  only thing that makes the two numbers differ is a bundle carrying one `(label, date)` twice,
  or a label several of the bundle's assets hold.

So: `insert` vs `inserted` is a check. `prices` vs `prices_inserted` is information. Do not
spend downtime-window minutes reconciling the second pair.

### 6. Verify counts

Two baselines, and they are not the same thing:

- **The bundle is the exact target** — for the tables a bundle carries. Portfolios, assets,
  transactions, and `asset_prices` (per restored asset) if you restored prices. Postgres was written from
  it, so those counts should match the bundle's, row for row.
- **The audit's row-count block from step 1 is a lower bound.** It was taken while the app was
  still serving, so any table that grew between step 1 and step 3 grew into the lost window.
  Postgres being *above* the step 1 numbers is expected; Postgres being *below* the bundle is
  a defect.

```bash
# what landed in Postgres. `users`, `split_sync` and the price tables are printed for the
# record and are deliberately left out of the comparison below — see what they mean.
psql "$DATABASE_URL" -c "
select 'portfolios'   t, count(*) from portfolios
union all select 'assets',       count(*) from assets
union all select 'transactions', count(*) from transactions
union all select 'asset_prices', count(*) from asset_prices
union all select 'fx_rates',     count(*) from fx_rates
union all select 'users',        count(*) from users
union all select 'split_sync',   count(*) from split_sync"

# what the bundle claimed, from the file itself
python3 - bundle-YYYY-MM-DD.json <<'PY'
import json, sys
b = json.load(open(sys.argv[1]))
print('portfolios  :', len(b['portfolios']))
print('assets      :', sum(len(p['assets']) for p in b['portfolios']))
print('transactions:', sum(len(a['transactions']) for p in b['portfolios'] for a in p['assets']))
print('prices      :', len(b.get('prices', [])))
PY
```

Only those three lines are comparable. The rest are not, and comparing them to a step-1
baseline is a mistake — the step-1 audit counted rows in a database the bundle never
transports:

- **`users` is not in a bundle at all.** No export carries a user row, so Postgres's `users`
  is built entirely by the new instance: the placeholder `local`/`bootstrap` row, which
  `ensure_bootstrap_owner` creates unconditionally at startup, plus one row per identity that
  has signed in to the new deployment. That is very often **fewer** than the SQLite file had,
  because the old file accumulated accounts that never logged in again. Expect it to differ
  in either direction; treat a match as coincidence.
- **`split_sync` is not in a bundle either.** It is a throttle table — one row per asset
  saying when its splits were last synced — and the bundle has no section for it. On
  Postgres it starts empty and grows as `POST /api/portfolios/<id>/sync-splits` runs, so its
  count means "how many of these assets have had a split sync since the cutover" and nothing
  more. A step-1 `split_sync` count has no relationship to it.
- `asset_prices` is keyed by `asset_id`, so a whole-table count is not the thing to compare:
  it also counts every other asset's history. Count the restored portfolios' own rows
  (`select count(*) from asset_prices where asset_id in (select id from assets where
  portfolio_id = any(array[...]))` using the ids the restore returned), and compare that with
  the restore's own `prices_inserted` (step 5). It is only *equal* if nothing fetched a new
  bar for those assets in between, which is exactly why the restore reports the number it
  wrote rather than the number the table holds.
- `fx_rates` is never written by a restore. A bundle has no section for a pair rate — the
  rate cache is repopulated by the app as reports ask for conversions — so the whole-table
  count above is a record of what the new instance has fetched, not of what came across.
- **`asset_pricing_identity` is not in a bundle either, and a restore does not rebuild it.**
  It is derived and disposable by design, but the price path falls back to `assets.symbol`
  when a row is missing, so a restored foreign listing is priced by its label — a different
  instrument or no price at all — until a resolve runs. After restoring, run
  `--reresolve-identity --apply` (see the section above) and check the resolved symbols
  before relying on the charts. That command clears cached closes when the resolved symbol
  differs from the label, so keep the priced bundle; see the re-resolve section above. A
  `replace` preview names this deletion in its warnings.
- Then compare a report, not just a count: `GET /api/portfolios/<id>/tax-summary` for one
  portfolio must reproduce the pre-cutover realized-P&L figure. `docs/walkthrough.md` §6
  covers the performance endpoint, and says plainly which of its four figures are
  constants today and therefore prove nothing.

### 7. Keep the SQLite PVC until Postgres has survived one backup cycle of its own

Not one *restore* of the bundle — a cycle: a scheduled backup of the Postgres instance that
ran, was stored, and was verified to be restorable. Until then the SQLite file is the only
proven-good copy of the data, and step 2's bundle is a logical copy with the same
limitations as the export that made it.

## Rollback

**Rollback after step 5 is not free: anything written to Postgres after the restore is not
in any bundle. Re-export from Postgres before declaring the cutover done.** Restoring the
step-2 bundle after the cutover is live therefore rolls back every write made since the
export — it is a rewind to the export's snapshot, not an undo of the last hour. If you do
roll back, the SQLite file is still the authority, the Postgres rows are the ones being
discarded, and the flag from step 5 goes back off.

The price history comes back only from a bundle that carried it and a target that allows it:
a reimport from a `prices[]`-less bundle leaves every chart empty, and a delisted symbol's
history is then unrecoverable. That is step 2's warning, and this is where it is paid for.

## What changed in the manifests, and in which order

The image side is done in this branch; the cluster side is not, and must not be done by
editing one file at a time.

1. **`backend_rust/Dockerfile` — done here.** `libsqlite3-dev` (builder) and `libsqlite3-0`
   (runtime) are gone: nothing links against them since the engine switch, and `ldd` on the
   release binary says so. The baked-in `ENV DATABASE_URL=sqlite:///app/data/portfolio.db`
   is gone too, along with the `VOLUME /app/data` it existed to fill. A default that points
   at a file database is not a convenience in a Postgres-only build — it is a pod that
   starts, refuses, and looks like a database outage. The URL now arrives from the runtime
   (`docker run -e DATABASE_URL=…`, or the deployment's Secret) and nothing else.
2. **`k8s/configmap.yaml` — the `sqlite:` key is inert, and was.**
   It ships `DATABASE_URL: "sqlite:///app/data/portfolio.db?mode=rwc"`. The reason given for
   leaving it when the engine switched was that a running cluster consumes this file, and that
   deleting it would break a live SQLite deployment on the next apply. **That reason is false**,
   measured 2026-11-27 on both clusters: no ConfigMap named `backend-config`, no Secret named
   `backend-secrets`, and no namespace named `investment-portfolio-manager` exists anywhere.
   Nothing applies `k8s/`. The key reaches no pod, so deleting it or leaving it breaks nothing;
   it is kept as a record, and `k8s/README.md` now says so plainly.

   What the ordering rule below actually governs is the **live** manifest, which lives in the
   `k8s-titan` repo as `apply/50-apps/portfolio-prism/portfolio-prism.yaml` — not in this
   repository.

   **The atomic set.** The CNPG `Database`, the `DatabaseRole`, and the Secret carrying the
   real DSN must all exist and be Ready **before** the one apply that removes
   `DATABASE_URL` from the ConfigMap, puts the real value in the Secret, and rolls the
   Postgres image. With `replicas: 1` and a `Recreate` rollout the old pod is torn down
   before the new one is created, so every other order — key removed first, Secret later,
   image already rolled — leaves no serving replica at all. Three facts true before the
   apply starts, not three applies made true in turn. The follow-up spec carries the ordering
   as its own numbered section.

   **Confirm the strategy on the live deployment before the apply.** `Recreate` is assumed
   throughout this document and in `AGENTS.md`, the README and the follow-up spec, but
   `k8s/app-deployment.yaml` declares no `spec.strategy` at all — and the Kubernetes default
   when the field is absent is `RollingUpdate`, not `Recreate`. So the hazard is real only if
   the live object says so, and it is worth knowing which you are about to cause: under
   `Recreate` a badly ordered apply is an outage, and under `RollingUpdate` it is a
   crash-looping new pod while the old SQLite pod keeps serving an image that can no longer
   reach the file it expects. Check, do not assume — and note the live namespace and deployment
   name are `apps/portfolio-prism`, not the `investment-portfolio-manager/app` this file used to
   name from the stale manifests:

   ```bash
   kubectl -n apps get deploy portfolio-prism -o jsonpath='{.spec.strategy.type}'
   echo
   ```

   **Measured on the live cluster, 2026-11-15: it prints `Recreate`.** The hazard is therefore the
   immediate-outage kind, and the ordering above is not optional. Note that this is a fact about the
   live object, not about this repository: `k8s/app-deployment.yaml` still declares no
   `spec.strategy`, so re-check after any apply that rebuilds the deployment from a manifest rather
   than editing the live object. If the field is ever absent the answer is `RollingUpdate`, and a
   badly ordered apply becomes a crash-looping new pod while the old SQLite pod keeps serving an
   image that can no longer reach the file it expects.
3. **`docker-compose.auth-test.yml` — changed here, because nothing runs it in anger.** It
   is a local harness, so its `DATABASE_URL` now comes from `.auth-test.env` and it fails
   with a named error rather than starting a backend that dies on its own configuration
   check. It still has no Postgres service of its own, and it is still the unvalidated file
   described in *Known limitations* above.
4. **`k8s/pv.yaml` / `k8s/pvc.yaml` (the file-backed volume) — leave them until step 7.**
   They are the rollback path. Retiring them is a decision with a date on it, not a cleanup.

## What this runbook has and has not been shown to do

- The audit script was run for real, with all three exit codes exercised; the transcript is
  in *Known limitations* above, in this file, so a clone can read it. The file it was run
  against was synthetic. That gap has since closed, and the result was not what the rehearsal
  predicted: run against a copy of the live production file, the audit **exited 2** because the
  deployed schema is older than the one it queries. See *Known limitations* above.
- Steps 2, 2b, 5 and 6 were executed end to end against a local Postgres cluster (export →
  preview → restore → price restore → metrics comparison), with `AUTH_MODE=disabled` in
  place of a real provider login. The provider half of `docs/walkthrough.md` §1–§2 is not
  runnable here and is unchanged. Step 2b is the same `preview` call step 5 makes, so the
  call itself is exercised; what is **not** exercised is a preview that actually refuses,
  against a bundle carrying a Python-era value the Rust decimal parser rejects. No such
  bundle exists in this workspace, which is exactly why step 2b says to run it against the
  real files rather than to trust that they are fine.
- Step 1 has now been executed against a real file (exit 2, above) and step 4 has been executed
  against a real cluster via GitOps. **Step 3 has never been executed at all** — it is a
  `kubectl scale` against a deployment no workspace here has ever stopped.
- What remains unproven is the part with data in it: steps 2, 2b, 5 and 6 against a **populated**
  production file, and a real provider login at the end of it. The local rehearsal covered the
  mechanics of those steps against a database someone had filled in a development workspace; the
  production run skipped them because the live file held no portfolios at all.
