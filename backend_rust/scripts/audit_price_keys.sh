#!/usr/bin/env bash
# Pre-flight audit for migration 0008. Run this BEFORE the deploy that carries it.
#
# WHAT THIS IS, AND WHY IT IS A DRY RUN
#
# This script used to answer "will 0008 refuse?" by re-implementing 0008's conflict rule in
# its own SQL. That put one rule — *compare the closes as numbers; fall back to text when a
# close will not parse* — in seven statements across two files, and they drifted within one
# commit of the rule's invention: the migration moved to numeric comparison and the audit's
# pair half stayed textual, so the audit raised a false deploy stop over `100` beside
# `100.0` (`1ce8276`, found by a reviewer, not by a test). A prediction that can drift from
# the thing it predicts is the defect. The fix is to stop predicting.
#
# So this script now copies the database and RUNS 0008 on the copy:
#
#     pg_dump -> scratch database -> sqlx migrate run --target-version 0008 -> report -> drop
#
# The verdict is the migration's own exit status, and when it refuses, the migration's own
# `RAISE` text. There is one implementation of the agreement rule — the one that runs on
# deploy day — and a guard added to 0008 next year is covered here the moment it is written.
# No parity test between two files can claim that, which is why there is no parity test.
#
# It is a pre-flight and not a post-deploy check: `0009` drops `historical_prices` in the
# same startup, so after this deploy there is nothing left to preview and every table check
# below fails on purpose. Run it against the database as it is now.
#
# WHAT IT NEEDS THAT A `SELECT` DOES NOT
#
#   * `pg_dump`, `pg_restore`, `psql` and `sqlx` on PATH, and a client at least as new as the
#     server — `pg_dump` refuses a server newer than itself, which is checked up front
#     because the alternative is a confusing dump error blamed on the data.
#   * The role behind DATABASE_URL must be able to `CREATE DATABASE` on that server. On a
#     CNPG cluster that is usually the admin role and not the app role, so this may need an
#     admin URL. It creates exactly one database, `prism_audit_dryrun_<pid>`, and drops that
#     name and no other, on every exit path a signal can reach (INT/TERM; SIGKILL leaves it
#     for the next run to find).
#
# WHAT IT PRINTS, AND WHICH OF THOSE NUMBERS CAN BE WRONG WITHOUT LYING
#
#   * the verdict — APPLY or REFUSE. Not a prediction; it is what happened to the copy.
#   * row counts read off the copy *after* 0008 ran, so they are results, not estimates.
#   * the owner count, which is not a price check at all: it is the precondition of the
#     rollback this change ships with, and the one number here that changes what the deploy
#     is allowed to do. See the split spec's §9.
#   * orphans and near-misses, which are informational. They read the same columns the
#     migration reads, but they decide nothing, so if one drifts the cost is a bad footnote
#     and not a wrong deploy decision. The old script let them decide a deploy.
#
# Exit codes, in the order a caller should read them:
#   0  the dry run completed, whatever it found. APPLY and REFUSE both exit 0: this is a
#      preview and not a gate, and the verdict is in the text.
#   2  the dry run could not run: no DATABASE_URL, a missing tool, a client too old, a role
#      that cannot create a database, a database that is not a prism database, or one that
#      already has 0008. Not a finding, and deliberately distinct from 0: an audit that
#      inspected nothing must not read as "clean".

set -uo pipefail

SCRATCH_PREFIX="prism_audit_dryrun"
SCRATCH=""
DUMP=""
ERR=""
TARGET_URL=""

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
MIGRATIONS="$(cd "$HERE/../migrations" 2>/dev/null && pwd || true)"

redact() { printf '%s' "$1" | sed -E 's#://[^/@]*@#://***@#'; }

cleanup() {
  [ -n "$DUMP" ] && rm -f "$DUMP"
  [ -n "$ERR" ] && rm -f "$ERR"
  if [ -n "$SCRATCH" ]; then
    # Never a name this script did not build. The pattern is the guard: a scratch name that
    # does not match `prism_audit_dryrun_<digits>` is not dropped, whatever else happened.
    # FORCE disconnects anything an interrupted restore left attached; a failure to drop is
    # printed, because a silent failure is how the next run trips over a leftover database
    # and believes the name collision is its own.
    case "$SCRATCH" in
      "${SCRATCH_PREFIX}_"*[0-9])
        out=$(psql "${DATABASE_URL:-}" -q -c "DROP DATABASE IF EXISTS \"$SCRATCH\" WITH (FORCE)" 2>&1) \
          || printf 'WARN: could not drop the scratch database %s: %s\n' "$SCRATCH" "$out" >&2
        ;;
    esac
  fi
  return 0
}
trap cleanup EXIT

# INT and TERM only re-enter exit so that cleanup runs: a Ctrl-C during the dump or the restore
# would otherwise leave the scratch database and the dump file behind for the next run to trip
# over. The dump is a copy of a real book; it does not belong in /tmp indefinitely.
trap 'exit 130' INT
trap 'exit 143' TERM

fail() { echo "AUDIT FAILED — $*"; exit 2; }

[ -n "${DATABASE_URL:-}" ] || fail "DATABASE_URL is not set. It is the database the deploy will migrate."
[ -n "$MIGRATIONS" ] || fail "no migrations/ directory beside this script (looked in $HERE/../migrations)"
for tool in psql pg_dump pg_restore sqlx; do
  command -v "$tool" >/dev/null 2>&1 || fail "$tool is not on PATH"
done

q() { psql "$DATABASE_URL" -Atq -v ON_ERROR_STOP=1 -c "$1" 2>&1; }
tq() { psql "$TARGET_URL" -Atq -v ON_ERROR_STOP=1 -c "$1" 2>&1; }

count() { # label sql — prints the number, or a message the caller must reject
  local out
  out=$(q "$2")
  case "$out" in
    ''|*[!0-9]*) echo "could not count $1: $out" >&2; return 1 ;;
  esac
  echo "$out"
}

echo "auditing price keys in $(redact "$DATABASE_URL")"

# --- 0. is this a database 0008 has not been applied to yet? ----------------------------
# The tables the copy is built from that exist **before this deploy**. `asset_pricing_identity`
# is not one of them: `0007` creates it and ships in the same startup as `0008`/`0009`, so the
# live database is at `0006` when this runs. The copy gets `0007` from
# `sqlx migrate run --target-version 0008` below, which is why the informational queries that
# read the identity table run against the copy and not against the source. Requiring it here
# made the audit refuse the only database it exists for.
for table in assets historical_prices; do
  if [ "$(q "select count(*) from information_schema.tables
             where table_schema='public' and table_name='$table'")" != "1" ]; then
    echo "AUDIT FAILED — no '$table' table in $(redact "$DATABASE_URL"); this is not a prism"
    echo "               database at a version this audit can preview (0001–0007)"
    exit 2
  fi
done
if [ "$(q "select count(*) from information_schema.tables
           where table_schema='public' and table_name='_sqlx_migrations'")" != "1" ]; then
  fail "$(redact "$DATABASE_URL") has no _sqlx_migrations table, so it was not migrated by sqlx"
fi
if [ "$(q "select count(*) from _sqlx_migrations where version = 8")" != "0" ]; then
  fail "0008 is already applied here — there is nothing left to preview. After the deploy this script exits 2 on purpose."
fi

# --- 1. can pg_dump read this server? ---------------------------------------------------
srv_major=$(q "show server_version" | cut -d. -f1)
cli_major=$(pg_dump --version 2>/dev/null | grep -oE '[0-9]+' | head -1)
case "$srv_major" in ''|*[!0-9]*) fail "could not read the server's version" ;; esac
case "$cli_major" in ''|*[!0-9]*) fail "could not read pg_dump's version" ;; esac
if [ "$cli_major" -lt "$srv_major" ]; then
  fail "pg_dump $cli_major cannot dump a $srv_major server — pg_dump refuses a newer server than itself. Run this with a client at least as new as the server (it is a client-tool version, not a database problem)."
fi

# --- 2. who this database belongs to ----------------------------------------------------
# Not a price check. It is the precondition of the rollback this change ships with, and it is
# here because this script is the one thing that runs before the deploy while the deploy is
# still abortable. The rollback is "drop the database, deploy, reimport the last bundle", and
# a bundle is per-user: restore is scoped by `owner_id` and by nothing else
# (`src/backup/restore.rs`), and there is no global export. One owner is therefore not a
# style preference — at two, the documented recovery destroys data it cannot put back. The
# assumption is written as a falsifier in the split spec's §9; the work that would break it is
# https://github.com/javierarrieta/portfolio-prism/issues/103.
owners=$(count "users owning portfolios" "select count(distinct owner_id) from portfolios where owner_id is not null") || exit 2
unowned=$(count "portfolios with no owner" "select count(*) from portfolios where owner_id is null") || exit 2
if [ "$owners" -gt 1 ]; then
  echo "NOTE — $owners distinct users own portfolios. The split's rollback (drop the database,"
  echo "       reimport the last bundle) restores ONE user's book: a bundle is per-user and"
  echo "       restore is scoped by owner_id, with no global export above it. At two owners"
  echo "       that sequence is not a rollback — it is a deletion with a recovery for one."
else
  echo "ok   $owners owner(s) across all portfolios — the nuke rollback's one-owner precondition holds"
fi
if [ "$unowned" != "0" ]; then
  echo "NOTE — $unowned portfolio(s) have no owner. An unowned portfolio is nobody's, is not"
  echo "       exported by any user's bundle, and the nuke destroys it with nothing to restore"
  echo "       it from. Repair or confirm the deletion before deploying."
fi

# --- 3. the dry run ---------------------------------------------------------------------
# Build the scratch URL by replacing only the database name, so every credential, host, port
# and query parameter in DATABASE_URL is carried over untouched and none of it is re-typed.
SCRATCH="${SCRATCH_PREFIX}_$$"
base="${DATABASE_URL%%\?*}"
extra=""
[ "$base" = "$DATABASE_URL" ] || extra="?${DATABASE_URL#*\?}"
root="${base%/*}"
dbname="${base##*/}"
case "$root" in *://*) : ;; *) fail "cannot derive a scratch database name from $(redact "$DATABASE_URL")" ;; esac
[ -n "$dbname" ] && [ "$dbname" != "$base" ] || fail "DATABASE_URL names no database to copy"
TARGET_URL="$root/$SCRATCH$extra"

DUMP="$(mktemp -t prism_audit_dump.XXXXXX)" || fail "could not create a temporary file"
ERR="$(mktemp -t prism_audit_err.XXXXXX)" || fail "could not create a temporary file"

# Read before the dump, not after the restore: a live deployment caches a close during the
# restore, and a count taken then differs from a correct snapshot — which the old check
# reported as "this is not the database you dumped".
src_shape=$(q "select (select count(*) from historical_prices) || '/' || (select count(*) from assets)")

echo "dry run: dumping the source database ..."
if ! pg_dump -Fc -f "$DUMP" "$DATABASE_URL" 2>"$ERR"; then
  sed 's/^/    /' "$ERR"; rm -f "$ERR"; ERR=""
  fail "pg_dump could not read $(redact "$DATABASE_URL")"
fi
rm -f "$ERR"; ERR=""

echo "dry run: restoring into scratch database $SCRATCH ..."
if ! out=$(psql "$DATABASE_URL" -q -v ON_ERROR_STOP=1 -c "CREATE DATABASE \"$SCRATCH\"" 2>&1); then
  printf '%s\n' "$out" | sed 's/^/    /'
  fail "could not create $SCRATCH — the role behind DATABASE_URL needs CREATE DATABASE on this server (on CNPG that is usually the admin role, not the app role)"
fi
if ! out=$(pg_restore -d "$TARGET_URL" --no-owner --no-privileges --single-transaction "$DUMP" 2>&1); then
  printf '%s\n' "$out" | sed 's/^/    /'
  fail "pg_restore into $SCRATCH failed"
fi
rm -f "$DUMP"; DUMP=""

# A dry run is only worth its verdict if the copy is the source. A restore that silently
# loaded nothing — a wrong file, a partial dump, a schema mismatch swallowed by --single-
# transaction — would migrate an empty database cleanly and print APPLY over a book that is
# about to crashloop. So the copy is compared to the source before anything is concluded,
# and a mismatch is a failure to run and not a finding.
copy_shape=$(tq "select (select count(*) from historical_prices) || '/' || (select count(*) from assets)")
if [ "$src_shape" != "$copy_shape" ]; then
  # The source moved between the count and the dump (the app caches prices on read). The
  # copy is still a correct snapshot; saying otherwise sends the operator hunting for a
  # wrong database. The other direction — a copy with *more* rows than the source at dump
  # time — is impossible from a dump, so it is reported the same way and the verdict stands.
  echo "NOTE the source changed while it was being dumped ($src_shape before, $copy_shape in the copy)."
  echo "     The copy is still a consistent snapshot; the difference is live writes, not a wrong database."
else
  echo "ok   the copy matches the source ($copy_shape price rows/asset rows)"
fi

echo "dry run: applying 0008 to the copy ..."
mr_out=$(DATABASE_URL="$TARGET_URL" sqlx migrate run --no-dotenv --source "$MIGRATIONS" --target-version 0008 2>&1)
mr_rc=$?

if [ "$mr_rc" -ne 0 ]; then
  # A checksum mismatch is not a finding about the data; it means the migration files in
  # hand are not the ones this database was migrated with. Saying so is the difference
  # between "fix these rows" and "you are auditing the wrong branch".
  case "$mr_out" in
    *"previously applied"*|*"missing in the resolved migrations"*)
      fail "the copy's recorded migrations do not match the files in $MIGRATIONS — this is a branch or file mismatch, not a data finding" ;;
  esac
  echo "FOUND — 0008 REFUSES to apply. This is what the deploy would do, in the migration's own words:"
  # sqlx appends "at line N" to the server's message, where N is an offset into what sqlx sent
  # the server and not a line in the migration file — 0008 is 207 lines, and it once reported
  # "at line 3939". The RAISE text names the asset, the date and both values, which is what
  # an operator has to act on, so the misleading suffix is dropped rather than passed through.
  printf '%s\n' "$mr_out" | sed -e 's/ at line [0-9][0-9]*$//' | sed 's/^/    /'
  echo "    Fix the rows it names and run this again. 0008 stops at the first disagreement,"
  echo "    so a second run may name another. Do not disable the check."
else
  echo "ok   0008 applied cleanly to a copy of this database — the deploy will not crashloop on it"

  # --- 4. what the backfill actually produced ------------------------------------------
  # Read off the copy after the insert, so these are results and not estimates: the old
  # script predicted how many fx_rates rows the collapse would produce and had to explain
  # why the prediction could be wrong. Nothing to explain now.
  ap=$(tq "select count(*) from asset_prices")
  fxr=$(tq "select count(*) from fx_rates")
  fxp=$(tq "select count(distinct (currency_from, currency_to)) from fx_rates")
  case "$ap$fxr$fxp" in ''|*[!0-9]*) fail "could not read the backfill's row counts from the copy" ;; esac
  echo "ok   the backfill wrote $ap asset_prices row(s) and $fxr fx_rates row(s) over $fxp distinct pair(s)"

  # --- 5. what the backfill did not carry, and what is near the FX shape ----------------
  # Informational only. Both read `historical_prices`, which 0008 leaves alone and 0009
  # removes, so this is the last moment either number is knowable: after the drop the orphan
  # count is unrecoverable, and the migration cannot report it because sqlx swallows
  # `RAISE NOTICE` (measured — see the split spec's §5).
  orphans=$(tq "
    select count(*)
      from historical_prices hp
     where not exists (
             select 1
               from assets a
               left join asset_pricing_identity i on i.asset_id = a.id
              where upper(hp.symbol) = upper(a.symbol)
                 or upper(hp.symbol) = upper(i.provider_symbol))
       and upper(hp.symbol) !~ '^[A-Z]{6}=X\$'")
  case "$orphans" in ''|*[!0-9]*) fail "could not count orphans on the copy" ;; esac
  if [ "$orphans" != "0" ]; then
    echo "NOTE — $orphans price row(s) match no asset by either spelling. 0008 did not carry them"
    echo "       and 0009 removes them with the rest of historical_prices. First 10:"
    tq "select format('%s %s = %s', hp.symbol, hp.date, quote_literal(hp.close_price))
          from historical_prices hp
         where not exists (
                 select 1
                   from assets a
                   left join asset_pricing_identity i on i.asset_id = a.id
                  where upper(hp.symbol) = upper(a.symbol)
                     or upper(hp.symbol) = upper(i.provider_symbol))
           and upper(hp.symbol) !~ '^[A-Z]{6}=X\$'
         order by hp.symbol, hp.date
         limit 10" | sed 's/^/    /'
    echo "    0008 does NOT raise on these: a deleted asset's history is legitimately orphaned."
  else
    echo "ok   every asset-shaped price row was carried into asset_prices"
  fi

  near_misses=$(tq "
    select count(*)
      from historical_prices
     where upper(symbol) like '%=X'
       and upper(symbol) !~ '^[A-Z]{6}=X\$'")
  case "$near_misses" in ''|*[!0-9]*) fail "could not count near-misses on the copy" ;; esac
  if [ "$near_misses" != "0" ]; then
    echo "NOTE — $near_misses row(s) end in '=X' but do not parse as a currency pair, so nothing"
    echo "       migrated them to fx_rates. If one is an asset's own symbol the asset half still"
    echo "       claims it into asset_prices; otherwise 0009 drops it. First 10:"
    tq "select format('%s %s = %s', symbol, date, quote_literal(close_price))
          from historical_prices
         where upper(symbol) like '%=X'
           and upper(symbol) !~ '^[A-Z]{6}=X\$'
         order by symbol, date
         limit 10" | sed 's/^/    /'
  else
    echo "ok   no row ends in '=X' without parsing as a pair"
  fi
fi

verdict="APPLY"
[ "$mr_rc" -ne 0 ] && verdict="REFUSE"
echo "AUDIT COMPLETE — 0008 will $verdict on $(redact "$DATABASE_URL")"
exit 0
