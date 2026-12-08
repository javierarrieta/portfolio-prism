#!/usr/bin/env bash
# Pre-flight audit for migration 0008. Run this BEFORE the deploy that carries it.
#
# It is a pre-flight and not a post-deploy check: `0009` drops `historical_prices` in the same
# startup, so once this deploy has run, every query below names a table that no longer exists
# and this script exits 2 by design. Run it against the database as it is now, before the
# apply — not afterwards to see how it went.
#
# Why it exists: `sqlx::migrate!` runs at startup (`main.rs`), so a migration that raises
# means the app does not boot — exit 1, crashloop, and the reason is in a container log
# rather than in front of whoever is deploying. `0008_price_tables.sql` raises in exactly
# two situations, which are one rule seen from its two halves:
#
#   asset — for one asset and one date, the close strings collected across every spelling
#           that reaches the asset are not all identical.
#   pair  — for one currency pair and one date, the close strings collected from every
#           FX-shaped spelling that maps to it are not all identical.
#
# On the asset side a spelling is the label (`assets.symbol`) and each resolved provider
# symbol the asset holds (`asset_pricing_identity.provider_symbol`), matched
# case-insensitively — so the same symbol stored as `SWDA` and `swda` is one spelling with
# two rows. A label against a provider, a case variant against its own spelling, and a
# formatting difference like '100' against '100.0' are all that same situation. On the pair
# side `EURUSD=X` and `eurusd=x` are one spelling in the same way.
#
# The migration refuses rather than picking a winner, because both rows claim to fill the
# same key and one of them is going to disappear: choosing silently puts a number on a tax
# statement with nothing to show a choice was made. This audit is the same question asked
# while the answer is still "fix these rows" rather than "the site is down".
#
# The other two numbers are the ones that do NOT raise, so nobody is surprised after the fact:
#
#   orphans  — rows in `historical_prices` that no asset claims, by either spelling. They are
#              dropped, not refused: a deleted asset's prices are legitimately orphaned, and
#              raising on them would block every database where anything was ever deleted.
#   fx       — rows shaped like a currency pair. These are NOT orphans: they become
#              `fx_rates` rows with the pair spelled in currency codes. The predicate is the
#              six-letter `=X` shape `currency_service`'s `pair_from_symbol` parses — stricter
#              than that function, which also accepts the six letters with no suffix. How many
#              rows that produces is reported, not assumed: two spellings of one pair-date
#              collapse onto one key, so it is not the row count.
#
# Spellings that AGREE are not a conflict and are not counted — and agreement is numeric, not
# textual: `100` and `100.0` are one value written two ways, one value is what gets written,
# and nothing is decided. A close that will not parse as a number cannot be compared to
# anything, so a group containing one is judged on its text and is printed.
#
# Exit codes, in the order a caller should read them:
#   0  the report is complete, whatever it found. This is a preview, not a gate — a
#      disagreement is something to resolve, not something to fail a build over.
#   2  could not run: no DATABASE_URL, no psql, a missing table, or the query failed. Not a
#      finding, and deliberately distinct from 0: an audit that inspected nothing must not
#      read as "clean".
#
# Prints what it inspected. A report that silently inspects nothing is worse than no report.

set -uo pipefail

if [ -z "${DATABASE_URL:-}" ]; then
  echo "AUDIT FAILED — DATABASE_URL is not set. It is the database the deploy will migrate."
  exit 2
fi

if ! command -v psql >/dev/null 2>&1; then
  echo "AUDIT FAILED — psql is not on PATH."
  exit 2
fi

q() { psql "$DATABASE_URL" -Atq -v ON_ERROR_STOP=1 -c "$1" 2>&1; }

echo "auditing price keys in $DATABASE_URL"

# The three tables the report is computed from. A missing one is not "nothing found", it is
# "could not look" — exit 2 rather than print zeros over an unmigrated database.
for table in assets historical_prices asset_pricing_identity; do
  if [ "$(q "select count(*) from information_schema.tables
             where table_schema='public' and table_name='$table'")" != "1" ]; then
    echo "AUDIT FAILED — no '$table' table in $DATABASE_URL; this is not a prism database"
    echo "               migrated to at least 0007"
    exit 2
  fi
done

count() { # label sql
  local out
  out=$(q "$2")
  case "$out" in
    ''|*[!0-9]*)
      echo "AUDIT FAILED — could not count $1: $out"
      exit 2 ;;
  esac
  echo "$out"
}

# --- 0. who this database belongs to -------------------------------------------------
# Not a price check. It is the precondition of the rollback this change ships with, and it is
# here because this script is the one thing that runs before the deploy while the deploy is
# still abortable. The rollback is "drop the database, deploy, reimport the last bundle", and
# a bundle is per-user: restore is scoped by `owner_id` and by nothing else
# (`src/backup/restore.rs`), and there is no global export. One owner is therefore not a
# style preference — at two, the documented recovery destroys data it cannot put back. The
# assumption is written as a falsifier in the split spec's §9; the work that would break it is
# https://github.com/javierarrieta/portfolio-prism/issues/103.
owners=$(count "users owning portfolios" "select count(distinct owner_id) from portfolios where owner_id is not null")
unowned=$(count "portfolios with no owner" "select count(*) from portfolios where owner_id is null")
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

# --- 1. asset-date pairs priced more than one way ------------------------------------
# The same rule the migration raises on, evaluated the same way: group the rows every claimed
# spelling reaches by (asset, date) and compare their closes **as numbers**. A group printed
# here is exactly a future `RAISE`, and the two cannot disagree about what a conflict is.
# `100` beside `100.0` is not one — same number, different text, and a deploy is not stopped
# for a formatting difference. A close that does not parse as a number cannot be compared, so
# any group containing one falls back to text and is printed.
conflicts=$(count "conflicted asset-date pairs" "
  with claimed as (
      select a.id as asset_id, upper(a.symbol) as spelling from assets a
      union
      select i.asset_id, upper(i.provider_symbol) from asset_pricing_identity i
  ), matched as (
      select c.asset_id, hp.date, hp.close_price,
             case when pg_input_is_valid(hp.close_price, 'numeric')
                  then hp.close_price::numeric end as close_numeric
        from claimed c
        join historical_prices hp on upper(hp.symbol) = c.spelling
  )
  select count(*) from (
      select asset_id, date
        from matched
       group by asset_id, date
      having (count(*) filter (where close_numeric is null) > 0
                  and count(distinct close_price) > 1)
              or (count(*) filter (where close_numeric is null) = 0
                      and count(distinct close_numeric) > 1)) g")
if [ "$conflicts" != "0" ]; then
  echo "FOUND — $conflicts asset-date pair(s) whose spellings do not agree on one number:"
  q "with claimed as (
         select a.id as asset_id, upper(a.symbol) as spelling from assets a
         union
         select i.asset_id, upper(i.provider_symbol) from asset_pricing_identity i
     ), matched as (
         select c.asset_id, hp.date, hp.close_price,
                case when pg_input_is_valid(hp.close_price, 'numeric')
                     then hp.close_price::numeric end as close_numeric
           from claimed c
           join historical_prices hp on upper(hp.symbol) = c.spelling
     )
     select format('asset %s (%s) %s: %s distinct closes: %s',
                   m.asset_id, a.symbol, m.date,
                   count(distinct m.close_price),
                   string_agg(distinct quote_literal(m.close_price), ', '
                              order by quote_literal(m.close_price)))
       from matched m
       join assets a on a.id = m.asset_id
      group by m.asset_id, a.symbol, m.date
     having (count(*) filter (where m.close_numeric is null) > 0
                 and count(distinct m.close_price) > 1)
             or (count(*) filter (where m.close_numeric is null) = 0
                     and count(distinct m.close_numeric) > 1)
      order by m.asset_id, m.date
      limit 10" | sed 's/^/    /'
  if [ "$conflicts" -gt 10 ]; then
    echo "    (first 10 of $conflicts)"
  fi
  echo "    0008 will refuse to apply. Decide which close is real per asset and date and"
  echo "    delete the other row by hand, or make them agree. Two texts of one number are"
  echo "    already agreement and are not listed here. Do not disable the check."
else
  echo "ok   every asset-date has a single close across its spellings"
fi

# --- 2. rows no asset claims ---------------------------------------------------------
# "Claims" is both spellings, because those are the two the backfill accepts. A row that
# matches neither is dropped by the backfill and disappears with the old table in 0009.
# FX-shaped rows are reported separately rather than folded in: they are migrated, not
# dropped, and counting them as orphans would overstate what is lost.
orphans=$(count "orphaned price rows" "
  select count(*)
    from historical_prices hp
   where not exists (
           select 1
             from assets a
             left join asset_pricing_identity i on i.asset_id = a.id
            where upper(hp.symbol) = upper(a.symbol)
               or upper(hp.symbol) = upper(i.provider_symbol))
     and upper(hp.symbol) !~ '^[A-Z]{6}=X\$'")
if [ "$orphans" != "0" ]; then
  echo "NOTE — $orphans price row(s) match no asset by either spelling. 0008 drops them;"
  echo "       they are left in historical_prices, which 0009 removes. First 10:"
  q "select format('%s %s = %s', hp.symbol, hp.date, quote_literal(hp.close_price))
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
  echo "ok   every asset-shaped price row is claimed by an asset"
fi

# --- 3. currency pairs ---------------------------------------------------------------
# The shape check IS the parse: `^[A-Z]{6}=X$` gives exactly two three-letter codes and
# `substr` reads them, so every FX-shaped row parses. How many `fx_rates` rows those become
# is a different question, and it is not the row count: `EURUSD=X` and `eurusd=x` on one
# date are one key, so two rows become one. That is why the number below is a group count
# rather than a claim about every row — and why it is only printed when the pair-dates agree:
# on a database 0008 refuses, none of those rows is written at all.
fx=$(count "FX-shaped price rows" "
  select count(*) from historical_prices where upper(symbol) ~ '^[A-Z]{6}=X\$'")
fx_pairs=$(count "distinct currency pairs" "
  select count(distinct (upper(substr(symbol, 1, 3)), upper(substr(symbol, 4, 3))))
    from historical_prices
   where upper(symbol) ~ '^[A-Z]{6}=X\$'")
fx_rows=$(count "fx_rates rows expected" "
  select count(*) from (
      select 1
        from historical_prices
       where upper(symbol) ~ '^[A-Z]{6}=X\$'
       group by upper(substr(symbol, 1, 3)), upper(substr(symbol, 4, 3)), date) g")
# Counted here rather than in the section below, because what this section says depends on
# it: on a database with a pair-date conflict the migration refuses before writing anything,
# so a row count and an `ok` would both be false. The detail of which pair-dates disagree is
# the next section's job.
#
# The rule is the migration's, copied: compare as numbers, fall back to text only when a
# close will not parse. `count(distinct close_price)` alone is textual and prints `100`
# beside `100.0` as a conflict 0008 will not raise, and a false alarm here costs the same
# deploy stop as a real one. Same shape as section 1 above, and for the same reason.
fx_conflicts=$(count "conflicted pair-date groups" "
  with pairs as (
      select upper(substr(symbol, 1, 3)) as cur_from,
             upper(substr(symbol, 4, 3)) as cur_to,
             date, close_price,
             case when pg_input_is_valid(close_price, 'numeric')
                  then close_price::numeric end as close_numeric
        from historical_prices
       where upper(symbol) ~ '^[A-Z]{6}=X\$'
  )
  select count(*) from (
      select cur_from, cur_to, date
        from pairs
       group by cur_from, cur_to, date
      having (count(*) filter (where close_numeric is null) > 0
                  and count(distinct close_price) > 1)
              or (count(*) filter (where close_numeric is null) = 0
                      and count(distinct close_numeric) > 1)) g")
if [ "$fx_conflicts" = "0" ]; then
  echo "ok   $fx FX-shaped row(s) over $fx_pairs distinct pair(s) become $fx_rows fx_rates row(s)"
  echo "     with the pair spelled in currency codes"
else
  echo "NOTE — $fx FX-shaped row(s) over $fx_pairs distinct pair(s), and no fx_rates row will be"
  echo "       written: the pair-date conflicts below make 0008 refuse."
fi

near_misses=$(count "FX-like rows that do not parse" "
  select count(*)
    from historical_prices
   where upper(symbol) like '%=X'
     and upper(symbol) !~ '^[A-Z]{6}=X\$'")
if [ "$near_misses" != "0" ]; then
  echo "NOTE — $near_misses row(s) end in '=X' but do not parse as a currency pair, so nothing"
  echo "       migrates them to fx_rates. If one is an asset's own symbol the asset half still"
  echo "       claims it into asset_prices; otherwise 0009 drops it. First 10:"
  q "select format('%s %s = %s', symbol, date, quote_literal(close_price))
       from historical_prices
      where upper(symbol) like '%=X'
        and upper(symbol) !~ '^[A-Z]{6}=X\$'
      order by symbol, date
      limit 10" | sed 's/^/    /'
else
  echo "ok   no row ends in '=X' without parsing as a pair"
fi

# --- 4. pair-dates priced more than one way ------------------------------------------
# The check the pair half raises on before it inserts anything. Two spellings of one pair
# that carry different closes reach one `fx_rates` key, so `INSERT ... ON CONFLICT DO
# NOTHING` would keep whichever the scan reached first. The existence guard cannot see it —
# a counterpart always exists, it is the other spelling's row — which is why the migration
# compares values and why this is its own section rather than a note on the one above.
if [ "$fx_conflicts" != "0" ]; then
  echo "FOUND — $fx_conflicts pair-date(s) whose spellings do not agree on one number:"
  q "with pairs as (
         select upper(substr(symbol, 1, 3)) as cur_from,
                upper(substr(symbol, 4, 3)) as cur_to,
                date, close_price,
                case when pg_input_is_valid(close_price, 'numeric')
                     then close_price::numeric end as close_numeric
           from historical_prices
          where upper(symbol) ~ '^[A-Z]{6}=X\$'
     )
     select format('%s/%s %s: %s distinct closes: %s',
                   cur_from, cur_to, date,
                   count(distinct close_price),
                   string_agg(distinct quote_literal(close_price), ', '
                              order by quote_literal(close_price)))
       from pairs
      group by cur_from, cur_to, date
     having (count(*) filter (where close_numeric is null) > 0
                 and count(distinct close_price) > 1)
             or (count(*) filter (where close_numeric is null) = 0
                     and count(distinct close_numeric) > 1)
      order by 1
      limit 10" | sed 's/^/    /'
  if [ "$fx_conflicts" -gt 10 ]; then
    echo "    (first 10 of $fx_conflicts)"
  fi
  echo "    0008 will refuse to apply. Decide which close is real per pair and date and"
  echo "    delete the other row by hand, or make them agree. Two texts of one number are"
  echo "    already agreement and are not listed here. Do not disable the check."
else
  echo "ok   every pair-date has a single close across its spellings"
fi

verdict="apply"
[ "$conflicts" != "0" ] && verdict="REFUSE to apply"
[ "$fx_conflicts" != "0" ] && verdict="REFUSE to apply"
echo "AUDIT COMPLETE — 0008 will $verdict on $DATABASE_URL"
exit 0
