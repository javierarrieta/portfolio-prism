#!/usr/bin/env bash
# The migration is the schema. This checks a Postgres database against it, and it pins
# four things, because each one has a different way of going wrong silently:
#
#   1. every column's type and NOT NULL-ness (68 columns of the ten app tables, 52 of
#      them NOT NULL — sqlx-postgres type-checks at run time, so a wrong column type is a
#      request failing in production rather than a compile error, and a column made
#      nullable is a `None` the Rust structs have no field for). The per-column pins cannot
#      see a column that was *added*, so the counts are checked too (`want_column_inventory`
#      at the end): an extra column fails the gate rather than passing because nothing
#      pinned, or unpinned, it.
#   2. ids being GENERATED *ALWAYS* identity, so a supplied id is refused: the SQL form
#      of the bundle rule that ids are never trusted from the file,
#   3. every `ON CONFLICT` target — `split_sync.asset_id`, the two price-table keys `0008`
#      adds (its own backfill already relies on both for `ON CONFLICT DO NOTHING`) and
#      `uq_users_issuer_subj` — plus the split-dedupe index, which is the #50 dedupe and is
#      not a key at all,
#   4. that the database being inspected was built from *these* files: the ledger must
#      hold one successful row per `*.sql` on disk (at least one) and each row's stored
#      checksum must equal the sha384 of its file. A bare count match would still
#      certify a database migrated from an older copy of 0001_init.sql — 1 = 1 — which
#      is the staleness this check exists to catch.
#
# Shell rather than a Rust test because it has to run during the engine switch, before
# sqlx's postgres feature exists.
#
# Run it against a database that has the migrations applied:
#   nix-shell -p postgresql_18 --run 'bash scripts/dev-db.sh'
#   sqlx migrate run --no-dotenv --database-url "$DATABASE_URL" --source migrations
#   DATABASE_URL="$DATABASE_URL" bash scripts/check_migrations.sh
# Set MIGRATIONS_DIR if the files are not in ../migrations relative to this script.
set -euo pipefail
: "${DATABASE_URL:?run scripts/dev-db.sh and export DATABASE_URL}"
: "${MIGRATIONS_DIR:=$(dirname "${BASH_SOURCE[0]}")/../migrations}"

command -v psql >/dev/null \
  || { echo "FAIL psql is not installed — run inside: nix-shell -p postgresql_18 --run '...'"; exit 1; }
command -v sha384sum >/dev/null \
  || { echo "FAIL sha384sum is not installed (GNU coreutils); the ledger check cannot tie the database to the files"; exit 1; }

# -w so a password prompt cannot hang a non-tty job; ON_ERROR_STOP so a broken query is
# an error here rather than an empty string that looks like a missing column.
q() { psql -w "$DATABASE_URL" -v ON_ERROR_STOP=1 -tAc "$1"; }

want() { # table column type
  local t
  t=$(q "select data_type from information_schema.columns
          where table_schema='public' and table_name='$1' and column_name='$2'") \
    || { echo "FAIL could not read the type of $1.$2 from $DATABASE_URL"; exit 1; }
  [ -n "$t" ] || { echo "FAIL $1.$2 does not exist in $DATABASE_URL"; exit 1; }
  [ "$t" = "$3" ] || { echo "FAIL $1.$2 is '$t', expected '$3'"; exit 1; }
  echo "ok   $1.$2 = $3"
}

# An array column. `data_type` is the literal "ARRAY" for every array type, so
# checking it alone would accept an int[] where a text[] is required; the element type
# is in `udt_name`, and that is what this pins.
want_array() { # table column element-udt-name
  local t u
  t=$(q "select data_type from information_schema.columns
          where table_schema='public' and table_name='$1' and column_name='$2'") \
    || { echo "FAIL could not read the type of $1.$2 from $DATABASE_URL"; exit 1; }
  [ -n "$t" ] || { echo "FAIL $1.$2 does not exist in $DATABASE_URL"; exit 1; }
  [ "$t" = "ARRAY" ] \
    || { echo "FAIL $1.$2 is '$t', expected an array"; exit 1; }
  u=$(q "select udt_name from information_schema.columns
          where table_schema='public' and table_name='$1' and column_name='$2'")
  [ "$u" = "$3" ] || { echo "FAIL $1.$2 is an array of '$u', expected '$3'"; exit 1; }
  echo "ok   $1.$2 = $3 array"
}

want_notnull() { # table column
  local n
  n=$(q "select is_nullable from information_schema.columns
          where table_schema='public' and table_name='$1' and column_name='$2'") \
    || { echo "FAIL could not read the nullability of $1.$2 from $DATABASE_URL"; exit 1; }
  [ "$n" = "NO" ] \
    || { echo "FAIL $1.$2 is nullable, but the migration declares it NOT NULL"; exit 1; }
  echo "ok   $1.$2 NOT NULL"
}

# Identity comes from pg_attribute.attidentity, not information_schema.columns.is_identity:
# `is_identity` is 'YES' for GENERATED *BY DEFAULT* too, and BY DEFAULT accepts a supplied
# id — the exact property this check exists to protect. 'a' is ALWAYS, 'd' is BY DEFAULT,
# empty is not an identity column at all.
want_identity() { # table column
  local a
  a=$(q "select attidentity from pg_attribute
          where attrelid = 'public.$1'::regclass and attname = '$2'") \
    || { echo "FAIL could not read the identity of $1.$2 from $DATABASE_URL"; exit 1; }
  case "$a" in
    a) echo "ok   $1.$2 identity = GENERATED ALWAYS" ;;
    d) echo "FAIL $1.$2 is GENERATED BY DEFAULT AS IDENTITY: a supplied id would be accepted, which is the bundle rule this check exists for"; exit 1 ;;
    *) echo "FAIL $1.$2 is not an identity column (attidentity='$a'), expected GENERATED ALWAYS (a)"; exit 1 ;;
  esac
}

want_pk() { # table expected-primary-key
  local d
  d=$(q "select coalesce(pg_get_constraintdef(oid), '') from pg_constraint
          where conrelid = 'public.$1'::regclass and contype = 'p'") \
    || { echo "FAIL could not read the primary key of $1 from $DATABASE_URL"; exit 1; }
  [ "$d" = "$2" ] || { echo "FAIL $1 primary key is '$d', expected '$2'"; exit 1; }
  echo "ok   $1 primary key = $2"
}

# The inventory the per-column pins below add up to. Every `want`/`want_notnull` line pins
# one column, and none of them notices a column that was added: a migration that ALTERs a
# table to add a column the Rust structs do not know about passes all of them. So the two
# counts the header quotes are checked as well, against the app tables the script pins —
# `_sqlx_migrations` is excluded because it is the ledger, and its shape is
# `want_migration_ledger`'s business, not this.
want_column_inventory() { # tables columns
  local t c
  t=$(q "select count(*) from information_schema.tables
          where table_schema = 'public' and table_type = 'BASE TABLE'
            and table_name <> '_sqlx_migrations'") \
    || { echo "FAIL could not count the tables of $DATABASE_URL"; exit 1; }
  [ "$t" = "$1" ] \
    || { echo "FAIL the schema has $t app tables, expected $1: one was added or removed, and the header count in this script is the only thing that would have said so"; exit 1; }
  c=$(q "select count(*)
           from information_schema.columns c
           join information_schema.tables t
             on t.table_schema = c.table_schema and t.table_name = c.table_name
          where c.table_schema = 'public' and t.table_type = 'BASE TABLE'
            and c.table_name <> '_sqlx_migrations'") \
    || { echo "FAIL could not count the columns of $DATABASE_URL"; exit 1; }
  [ "$c" = "$2" ] \
    || { echo "FAIL the schema has $c app columns, expected $2: one was added or removed, and the per-column pins below cannot see an addition"; exit 1; }
  echo "ok   $1 app tables and $2 columns across them"
}

# A named unique index, keyed on exactly the given columns. Every ON CONFLICT target in
# the code needs one: with no matching index the statement is rejected when the plan is
# built, so the request that first reaches that line fails.
want_unique() { # table index-name "(col, ...)"
  local row uniq cols
  row=$(q "select concat_ws('|', i.indisunique,
                 (select string_agg(a.attname, ', ' order by k.ord)
                    from unnest(i.indkey) with ordinality as k(attnum, ord)
                    join pg_attribute a on a.attrelid = i.indrelid and a.attnum = k.attnum))
            from pg_class t
            join pg_namespace n on n.oid = t.relnamespace
            join pg_index i on i.indrelid = t.oid
            join pg_class x on x.oid = i.indexrelid
            where n.nspname = 'public' and t.relname = '$1' and x.relname = '$2'") \
    || { echo "FAIL could not read index $2 from $DATABASE_URL"; exit 1; }
  [ -n "$row" ] \
    || { echo "FAIL $1.$2 does not exist, and an ON CONFLICT target needs a matching unique index"; exit 1; }
  IFS='|' read -r uniq cols <<<"$row"
  [ "$uniq" = "t" ] || { echo "FAIL $1.$2 must be UNIQUE, it is not"; exit 1; }
  [ "($cols)" = "$3" ] || { echo "FAIL $1.$2 keys on ($cols), expected $3"; exit 1; }
  echo "ok   $1.$2 = unique, keyed on $3"
}

# The gate inspects a database; this is what ties that database to these exact files.
# sqlx stores sha384(file contents) as the checksum (sqlx-core-0.8.6
# src/migrate/migration.rs:25), so a database migrated from an older copy of a file
# fails on content rather than passing a bare count comparison.
want_migration_ledger() {
  local dir="$MIGRATIONS_DIR" files n applied f base v d sum stored
  [ -d "$dir" ] \
    || { echo "FAIL migrations directory '$dir' not found; set MIGRATIONS_DIR"; exit 1; }
  files=$(find "$dir" -maxdepth 1 -type f -name '*.sql' | LC_ALL=C sort)
  n=$(printf '%s\n' "$files" | sed '/^$/d' | wc -l | tr -d '[:space:]')
  [ "$n" -gt 0 ] \
    || { echo "FAIL no *.sql file found in '$dir': there is nothing to tie $DATABASE_URL to"; exit 1; }
  applied=$(q "select count(*) from _sqlx_migrations where success") \
    || { echo "FAIL cannot read _sqlx_migrations from $DATABASE_URL — has 'sqlx migrate run' been applied to it?"; exit 1; }
  [ "$applied" = "$n" ] \
    || { echo "FAIL $DATABASE_URL holds $applied applied migration(s) but $dir holds $n .sql file(s): this database is not at the schema the gate is checking"; exit 1; }
  while IFS= read -r f; do
    [ -n "$f" ] || continue
    base=$(basename "$f")
    v=${base%%_*}
    case "$v" in
      ''|*[!0-9]*) echo "FAIL '$base' is not named <version>_<description>.sql"; exit 1 ;;
    esac
    v=$((10#$v))
    d=${base#*_}
    d=${d%.sql}
    # sqlx stores the description with underscores turned into spaces, so a migration
    # whose name has more than one word in it never matched, and two branches each
    # independently discovered this on their own first multi-word migration
    # (0002_transaction_type_check.sql and 0003_api_token.sql). Comparing the file name
    # verbatim reports an applied migration as missing. 0001_init.sql has one word, which
    # is how it sat unnoticed through two migrations.
    d=${d//_/ }
    sum=$(sha384sum "$f" | cut -d' ' -f1)
    stored=$(q "select encode(checksum, 'hex') from _sqlx_migrations
                  where version = $v and description = '$d' and success") \
      || { echo "FAIL cannot read the stored checksum of $base from $DATABASE_URL"; exit 1; }
    [ -n "$stored" ] \
      || { echo "FAIL $base is on disk but not applied in $DATABASE_URL (version $v, description '$d')"; exit 1; }
    [ "$stored" = "$sum" ] \
      || { echo "FAIL $base on disk is sha384 $sum but $DATABASE_URL applied it as $stored: this database was migrated from a different copy of this file"; exit 1; }
  done <<<"$files"
  echo "ok   _sqlx_migrations = $applied applied, each stored checksum matching its file in $dir"
}

# The split dedupe is an index, not a query. `apply_split_events` inserts with
# `ON CONFLICT DO NOTHING` and has no read-based check of its own, so a schema that
# drops `uq_split_asset_date` silently reintroduces #50 — two concurrent syncs doubling
# a split adjustment and corrupting cost basis. A gate that checked only tables and
# column types would have passed that schema, which makes it complicit in the bug it
# exists to prevent, so the index itself is asserted: present, unique, partial on SPLIT,
# and keyed on the UTC calendar day, on the same case-insensitive expression the CHECK uses.
# The transaction-type CHECK, pinned to its exact definition.
#
# Three places name this vocabulary and nothing imports it between them: the `TxType` enum
# the API accepts, `backup::KNOWN_TRANSACTION_TYPES` the bundle schema enumerates, and this
# constraint. `tests/tx_type_test.rs` connects the first two and greps the SQL text for the
# third; this connects the third to the *live database*, which is where a migration that
# never ran would otherwise go unnoticed — the same blind spot `check_migrations.sh` exists
# for everywhere else.
#
# The definition is `upper(btrim(type)) = ANY (...)` rather than `type IN (...)` on purpose:
# legacy rows hold `buy` and the constraint must accept them without a rewrite. A future
# edit that "simplifies" it to `type IN ('BUY','SELL','SPLIT')` would make every legacy
# lowercase row refuse a later ALTER, so the whole expression is asserted, not just the
# value list.
want_type_check() {
  local d
  d=$(q "select coalesce(pg_get_constraintdef(oid), '') from pg_constraint
          where conrelid = 'public.transactions'::regclass and conname = 'transactions_type_check'") \
    || { echo "FAIL could not read transactions_type_check from $DATABASE_URL"; exit 1; }
  [ -n "$d" ] \
    || { echo "FAIL transactions has no transactions_type_check in $DATABASE_URL: migration 0002 has not been applied here, and a gate that passed anyway would be certifying an unconstrained column"; exit 1; }
  [ "$d" = "CHECK ((upper(btrim(type)) = ANY (ARRAY['BUY'::text, 'SELL'::text, 'SPLIT'::text])))" ] \
    || { echo "FAIL transactions_type_check is '$d', expected the case-insensitive upper(btrim(type)) form over BUY, SELL, SPLIT"; exit 1; }
  echo "ok   transactions.transactions_type_check = upper(btrim(type)) IN BUY|SELL|SPLIT"
}

# The status CHECK, pinned to its exact definition.
#
# `staged -> approved -> applied` plus `discarded` is the whole approval gate, and the
# transition rules live in `agent::staging` as conditional UPDATEs. This constraint is the
# only thing that stops a fourth status being written by hand — and a status nothing
# recognises would make a batch permanently unapproachable rather than visibly wrong.
want_status_check() {
  local d
  d=$(q "select coalesce(pg_get_constraintdef(oid), '') from pg_constraint
          where conrelid = 'public.agent_staged_batch'::regclass and conname = 'agent_staged_batch_status_check'") \
    || { echo "FAIL could not read agent_staged_batch_status_check from $DATABASE_URL"; exit 1; }
  [ -n "$d" ] \
    || { echo "FAIL agent_staged_batch has no status CHECK in $DATABASE_URL: migration 0004 has not been applied here"; exit 1; }
  case "$d" in
    *"'staged'"*"'approved'"*"'applied'"*"'discarded'"*) ;;
    *) echo "FAIL agent_staged_batch status CHECK is '$d', expected the four states staged/approved/applied/discarded"; exit 1 ;;
  esac
  echo "ok   agent_staged_batch.status CHECK = staged|approved|applied|discarded"
}

want_split_dedupe_index() {
  local row uniq partial pred def
  row=$(q "select concat_ws('|', i.indisunique, (i.indpred is not null),
                             coalesce(pg_get_expr(i.indpred, i.indrelid), ''),
                             pg_get_indexdef(i.indexrelid))
            from pg_class t
            join pg_namespace n on n.oid = t.relnamespace
            join pg_index i on i.indrelid = t.oid
            join pg_class x on x.oid = i.indexrelid
            where n.nspname = 'public' and t.relname = 'transactions'
              and x.relname = 'uq_split_asset_date'") \
    || { echo "FAIL could not read uq_split_asset_date from $DATABASE_URL"; exit 1; }
  [ -n "$row" ] \
    || { echo "FAIL transactions.uq_split_asset_date is missing; apply_split_events dedupes by conflict and has no read-based check (#50)"; exit 1; }
  IFS='|' read -r uniq partial pred def <<<"$row"
  [ "$uniq" = "t" ] || { echo "FAIL uq_split_asset_date must be UNIQUE, it is not"; exit 1; }
  [ "$partial" = "t" ] \
    || { echo "FAIL uq_split_asset_date must be partial (WHERE type = 'SPLIT'); a full index would constrain every transaction type"; exit 1; }
  # Pinned to the case-insensitive form, and pinned tightly. `0001` created this predicate as
  # `type = 'SPLIT'` and `0002`'s CHECK accepts a lowercase `split`, so a schema that regressed
  # to the old predicate would still be a valid-looking unique index while being blind to every
  # variant spelling — the exact asymmetry `0005` exists to close. Matching a substring that
  # both forms satisfy would make this assertion vacuous, so it names the expression.
  case "$pred" in
    *"upper(btrim(type)) = 'SPLIT'"*) ;;
    *"type = 'SPLIT'"*)
      echo "FAIL uq_split_asset_date predicate is '$pred': case-sensitive, so a row typed 'split' passes transactions_type_check and escapes the dedupe. Migration 0005 rebuilds it on upper(btrim(type))."
      exit 1 ;;
    *) echo "FAIL uq_split_asset_date predicate is '$pred', expected upper(btrim(type)) = 'SPLIT'"; exit 1 ;;
  esac
  case "$def" in
    *"AT TIME ZONE 'UTC'"*::date*) ;;
    *) echo "FAIL uq_split_asset_date must key on the UTC calendar day, (date AT TIME ZONE 'UTC')::date; definition is: $def"; exit 1 ;;
  esac
  case "$def" in
    *"(asset_id,"*) ;;
    *) echo "FAIL uq_split_asset_date must lead with asset_id; definition is: $def"; exit 1 ;;
  esac
  echo "ok   transactions.uq_split_asset_date = unique, partial on SPLIT, keyed on (asset_id, UTC day)"
}

# `assets.exchange` is stored uppercase, and this CHECK is the cheap half of the MIC rule —
# the other half is the table lookup in `services::assets::insert`. Pinned by exact
# definition for the reason `want_asset_symbol_index` states: a `\d` listing cannot tell a
# case-folding CHECK from a membership CHECK.
want_assets_exchange_check() {
  local d
  d=$(q "select coalesce(pg_get_constraintdef(oid), '') from pg_constraint
          where conrelid = 'public.assets'::regclass and conname = 'assets_exchange_check'") \
    || { echo "FAIL could not read assets_exchange_check from $DATABASE_URL"; exit 1; }
  [ -n "$d" ] \
    || { echo "FAIL assets has no exchange CHECK in $DATABASE_URL: migration 0007 has not been applied here"; exit 1; }
  case "$d" in
    *"upper(exchange)"*) echo "ok   assets.assets_exchange_check folds to upper(exchange)" ;;
    *) echo "FAIL assets_exchange_check is '$d', expected the upper(exchange) form"; exit 1 ;;
  esac
}

# The asset-identity index, pinned to its exact definition.
#
# Asset identity inside a portfolio is the rule the whole import path is written against,
# and until `0006` it lived only in software: a `SELECT`-then-`INSERT` with a window in the
# middle. This asserts the constraint exists and keys on the expression the code compares,
# because an index on the bare `symbol` would look identical in a `\d` listing while enforcing
# a different rule — it would still admit `aapl` beside `AAPL`, which is the exact duplicate
# the lookup is blind to.
want_asset_symbol_index() {
  local row uniq def cols
  row=$(q "select concat_ws('|', i.indisunique, pg_get_indexdef(i.indexrelid))
            from pg_class t
            join pg_namespace n on n.oid = t.relnamespace
            join pg_index i on i.indrelid = t.oid
            join pg_class x on x.oid = i.indexrelid
            where n.nspname = 'public' and t.relname = 'assets'
              and x.relname = 'uq_assets_portfolio_symbol'") \
    || { echo "FAIL could not read uq_assets_portfolio_symbol from $DATABASE_URL"; exit 1; }
  [ -n "$row" ] \
    || { echo "FAIL assets.uq_assets_portfolio_symbol is missing; asset identity is a SELECT-then-INSERT with no constraint behind it (migration 0006)"; exit 1; }
  IFS='|' read -r uniq def <<<"$row"
  [ "$uniq" = "t" ] || { echo "FAIL uq_assets_portfolio_symbol must be UNIQUE, it is not"; exit 1; }
  case "$def" in
    *"(portfolio_id, upper(symbol))"*) ;;
    *) echo "FAIL uq_assets_portfolio_symbol must key on (portfolio_id, upper(symbol)); the code compares the upper-cased symbol, so an index on the bare column enforces a different rule. Definition is: $def"; exit 1 ;;
  esac
  # Leading column order, asserted separately so a definition that swaps the two — legal SQL,
  # useless for the per-portfolio lookup — is named rather than waved through.
  case "$def" in
    *"(portfolio_id,"*) ;;
    *) echo "FAIL uq_assets_portfolio_symbol must lead with portfolio_id; definition is: $def"; exit 1 ;;
  esac
  echo "ok   assets.uq_assets_portfolio_symbol = unique on (portfolio_id, upper(symbol))"
}

# The provenance index, pinned to its exact definition.
#
# `transactions.provenance_portfolio_id` carries an `ON DELETE RESTRICT` foreign key to
# `portfolios(id)`. The delete-portfolio route counts references with a `SELECT COUNT(*)`
# before attempting the DELETE; without this index that count is a full table scan on
# every delete attempt, and the FK RESTRICT check itself would also scan. The index is
# the only thing keeping both paths O(log n).
want_provenance_index() {
  local row def
  row=$(q "select pg_get_indexdef(i.indexrelid)
            from pg_class t
            join pg_namespace n on n.oid = t.relnamespace
            join pg_index i on i.indrelid = t.oid
            join pg_class x on x.oid = i.indexrelid
            where n.nspname = 'public' and t.relname = 'transactions'
              and x.relname = 'transactions_provenance_portfolio_idx'") \
    || { echo "FAIL could not read transactions_provenance_portfolio_idx from $DATABASE_URL"; exit 1; }
  [ -n "$row" ] \
    || { echo "FAIL transactions.transactions_provenance_portfolio_idx is missing; the delete-portfolio provenance count and the FK RESTRICT check would both full-scan transactions (migration 0010)"; exit 1; }
  def="$row"
  case "$def" in
    *"(provenance_portfolio_id)"*) ;;
    *) echo "FAIL transactions_provenance_portfolio_idx must key on (provenance_portfolio_id); definition is: $def"; exit 1 ;;
  esac
  echo "ok   transactions.transactions_provenance_portfolio_idx = on (provenance_portfolio_id)"
}

# --- users --------------------------------------------------------------------------
# token_version is BIGINT because auth/guard.rs decodes it into an i64 and sqlx-postgres
# will not decode INT4 into i64; INTEGER would fail every authenticated request.
want users id            bigint
want users issuer        text
want users subj          text
want users email         text
want users name          text
want users is_active     boolean
want users token_version bigint
want users created_at    "timestamp with time zone"
want users last_login_at "timestamp with time zone"
want_notnull users id
want_notnull users issuer
want_notnull users subj
want_notnull users is_active
want_notnull users token_version
want_notnull users created_at

# --- portfolios ---------------------------------------------------------------------
want portfolios id            bigint
want portfolios owner_id      bigint
want portfolios name          text
want portfolios description   text
want portfolios currency      text
want portfolios base_currency text
want_notnull portfolios id
want_notnull portfolios name
want_notnull portfolios currency
want_notnull portfolios base_currency

# --- assets -------------------------------------------------------------------------
want assets id           bigint
want assets portfolio_id bigint
want assets symbol       text
want assets name         text
want assets asset_type   text
want assets sector       text
want assets currency     text
want assets isin         text
want assets exchange     text
want_notnull assets id
want_notnull assets portfolio_id
want_notnull assets symbol
want_notnull assets name
want_notnull assets asset_type
want_notnull assets currency

# --- transactions -------------------------------------------------------------------
# price/quantity/fee stay TEXT by policy (decimal as a string, spec §3); date is
# timestamptz, which is also what uq_split_asset_date's UTC-day expression needs.
want transactions id       bigint
want transactions asset_id bigint
want transactions type     text
want transactions quantity text
want transactions price    text
want transactions fee      text
want transactions date     "timestamp with time zone"
want transactions provenance_portfolio_id bigint
want_notnull transactions id
want_notnull transactions asset_id
want_notnull transactions type
want_notnull transactions quantity
want_notnull transactions price
want_notnull transactions fee
want_notnull transactions date
want_notnull transactions provenance_portfolio_id

# --- asset_prices -------------------------------------------------------------------
# The asset-owned half of the split: a close is keyed by the asset, so deleting the asset
# takes its history with it (`ON DELETE CASCADE`, counted in tests/foreign_keys_test.rs).
# `close_price` stays TEXT, the shape the table it replaced had — NUMERIC is a separate
# decision, and nothing here depends on leaving it.
want asset_prices asset_id    bigint
want asset_prices date        date
want asset_prices close_price text
want_notnull asset_prices asset_id
want_notnull asset_prices date
want_notnull asset_prices close_price
# One close per asset per day is the key every reader will use; a second row would leave
# the reader picking one by row order.
want_pk asset_prices "PRIMARY KEY (asset_id, date)"

# --- fx_rates -----------------------------------------------------------------------
# Market data with no owner: the pair is spelled in currency codes, never in the provider's
# `EURUSD=X` form.
want fx_rates currency_from text
want fx_rates currency_to   text
want fx_rates date          date
want fx_rates close_price   text
want_notnull fx_rates currency_from
want_notnull fx_rates currency_to
want_notnull fx_rates date
want_notnull fx_rates close_price
want_pk fx_rates "PRIMARY KEY (currency_from, currency_to, date)"

# --- split_sync ---------------------------------------------------------------------
# last_synced_at is DATE, not TIMESTAMPTZ: it is written as date_naive() and compared as
# a calendar day, so storing it as an instant would let a session timezone move the
# 30-day throttle window (#38).
want split_sync asset_id       bigint
want split_sync last_synced_at date
want split_sync covered_from   date
want_notnull split_sync asset_id
want_notnull split_sync last_synced_at

# --- agent_staged_batch -----------------------------------------------------------
# The row that makes the approval gate persistent. The nullable columns are the state
# machine, so they are pinned as deliberately as any type: `approved_at` NULL means no
# human has acted yet, `applied_at` NULL means nothing was written, and `approved_by` is
# the only column here that is an audit field rather than a relationship.
#
# `payload` and `preview` are jsonb and NOT NULL together: a batch that stored one but not
# the other would let the human approve something the apply step then writes differently.
want agent_staged_batch id           bigint
want agent_staged_batch handle       text
want agent_staged_batch user_id      bigint
want agent_staged_batch payload      jsonb
want agent_staged_batch preview      jsonb
want agent_staged_batch status       text
want agent_staged_batch created_at   "timestamp with time zone"
want agent_staged_batch expires_at   "timestamp with time zone"
want agent_staged_batch approved_at  "timestamp with time zone"
want agent_staged_batch approved_by  bigint
want agent_staged_batch applied_at   "timestamp with time zone"
want_notnull agent_staged_batch id
want_notnull agent_staged_batch handle
want_notnull agent_staged_batch user_id
want_notnull agent_staged_batch payload
want_notnull agent_staged_batch preview
want_notnull agent_staged_batch status
want_notnull agent_staged_batch created_at
want_notnull agent_staged_batch expires_at

# --- api_token ----------------------------------------------------------------------
# `secret_hash` and not `secret`: the plaintext is shown once at mint and is
# unrecoverable afterwards, so there is nothing in this table worth restoring or
# cascading. `scopes` is TEXT[] rather than a CHECK over ('read','import') on purpose —
# the vocabulary has exactly one authority, the `Scope` enum in `auth/pat.rs`, and a
# second copy of it in a constraint is how the two drift apart.
#
# The three nullable timestamps are the table's whole design, so their nullability is
# pinned as deliberately as any type: `expires_at` NULL means no expiry, `last_used_at`
# NULL means never used, `revoked_at` NULL means live. A migration that made any of
# them NOT NULL with a sentinel would silently change what "no expiry" means.
want api_token id           bigint
want api_token user_id      bigint
want api_token secret_hash  text
want api_token label        text
want_array api_token scopes _text
want api_token expires_at   "timestamp with time zone"
want api_token last_used_at "timestamp with time zone"
want api_token revoked_at   "timestamp with time zone"
want api_token created_at   "timestamp with time zone"
want_notnull api_token id
want_notnull api_token user_id
want_notnull api_token secret_hash
want_notnull api_token label
want_notnull api_token scopes
want_notnull api_token created_at

# --- asset_pricing_identity ----------------------------------------------------------
# The resolution cache `0007` adds: which provider symbol an asset's identity resolved to.
# `currency` is nullable because a resolver may know the symbol and not the currency, which
# is a different state from "no resolution" (no row at all); the NOT NULLs are the columns
# a row is meaningless without.
want asset_pricing_identity asset_id        bigint
want asset_pricing_identity provider        text
want asset_pricing_identity provider_symbol text
want asset_pricing_identity source          text
want asset_pricing_identity currency        text
want asset_pricing_identity resolved_at     date
want_notnull asset_pricing_identity asset_id
want_notnull asset_pricing_identity provider
want_notnull asset_pricing_identity provider_symbol
want_notnull asset_pricing_identity source
want_notnull asset_pricing_identity resolved_at
# One resolution per asset per provider is the shape every write path assumes: a second row
# for the same pair would leave the reader picking one by row order.
want_pk asset_pricing_identity "PRIMARY KEY (asset_id, provider)"

# --- keys, identity, and the ledger -------------------------------------------------
want_identity api_token    id
want_identity agent_staged_batch id
want_identity users        id
want_identity portfolios   id
want_identity assets       id
want_identity transactions id

# A key a query is written against rather than inferred: `split_sync` is upserted and
# deleted by asset_id alone. The price keys are pinned above, beside their tables.
want_pk split_sync "PRIMARY KEY (asset_id)"

# The third ON CONFLICT target: provision_or_update inserts the user row with
# `ON CONFLICT (issuer, subj) DO NOTHING` (auth/oidc.rs:304), so without this index every
# first login fails when the plan is built rather than writing a duplicate identity.
want_unique users uq_users_issuer_subj "(issuer, subj)"
# The handle is the only name a batch has outside the database, and every route resolves
# it. Without uniqueness two rows could answer the same handle and approval would land on
# whichever the planner reached first.
want_unique agent_staged_batch agent_staged_batch_handle_key "(handle)"
# The uniqueness the token path depends on: `pat::lookup` finds exactly one row by
# hash, and a second row with the same hash would make two tokens interchangeable.
want_unique api_token api_token_secret_hash_key "(secret_hash)"

want_split_dedupe_index
want_asset_symbol_index
want_provenance_index
want_assets_exchange_check
want_type_check
want_status_check
want_column_inventory 10 68
want_migration_ledger

echo "schema shape ok"
