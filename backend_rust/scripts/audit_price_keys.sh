#!/usr/bin/env bash
# Pre-flight audit for migration 0008. Run this BEFORE the deploy that carries it.
#
# Why it exists: `sqlx::migrate!` runs at startup (`main.rs`), so a migration that raises
# means the app does not boot — exit 1, crashloop, and the reason is in a container log
# rather than in front of whoever is deploying. `0008_price_tables.sql` raises in exactly
# one situation:
#
#   for one asset and one date, the close strings collected across every spelling that
#   reaches the asset are not all identical.
#
# A spelling is the asset's label (`assets.symbol`) and each resolved provider symbol it
# holds (`asset_pricing_identity.provider_symbol`), matched case-insensitively — so the same
# symbol stored as `SWDA` and `swda` is one spelling with two rows. A label against a
# provider, a case variant against its own spelling, and a formatting difference like '100'
# against '100.0' are all that same situation.
#
# The migration refuses rather than picking a winner, because both rows claim to be the same
# asset's close on the same day and one of them is going to disappear: choosing silently puts
# a number on a tax statement with nothing to show a choice was made. This audit is the same
# question asked while the answer is still "fix these rows" rather than "the site is down".
#
# The other two numbers are the ones that do NOT raise, so nobody is surprised after the fact:
#
#   orphans  — rows in `historical_prices` that no asset claims, by either spelling. They are
#              dropped, not refused: a deleted asset's prices are legitimately orphaned, and
#              raising on them would block every database where anything was ever deleted.
#   fx       — rows shaped like a currency pair. These are NOT orphans: they are copied to
#              `fx_rates` with the pair spelled in currency codes. The predicate is the one
#              `currency_service` already uses to recognise a pair.
#
# Spellings that AGREE are not a conflict and are not counted: one value is what gets
# written, so nothing is decided and nothing is lost.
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

# --- 1. asset-date pairs priced more than one way ------------------------------------
# The same rule the migration raises on, evaluated the same way: group the rows every claimed
# spelling reaches by (asset, date) and count the distinct TEXT closes. A group printed here
# is exactly a future `RAISE`, and the two cannot disagree about what a conflict is.
conflicts=$(count "conflicted asset-date pairs" "
  with claimed as (
      select a.id as asset_id, upper(a.symbol) as spelling from assets a
      union
      select i.asset_id, upper(i.provider_symbol) from asset_pricing_identity i
  ), matched as (
      select c.asset_id, hp.date, hp.close_price
        from claimed c
        join historical_prices hp on upper(hp.symbol) = c.spelling
  )
  select count(*) from (
      select asset_id, date
        from matched
       group by asset_id, date
      having count(distinct close_price) > 1) g")
if [ "$conflicts" != "0" ]; then
  echo "FOUND — $conflicts asset-date pair(s) with more than one distinct close:"
  q "with claimed as (
         select a.id as asset_id, upper(a.symbol) as spelling from assets a
         union
         select i.asset_id, upper(i.provider_symbol) from asset_pricing_identity i
     ), matched as (
         select c.asset_id, hp.date, hp.close_price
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
     having count(distinct m.close_price) > 1
      order by m.asset_id, m.date
      limit 10" | sed 's/^/    /'
  if [ "$conflicts" -gt 10 ]; then
    echo "    (first 10 of $conflicts)"
  fi
  echo "    0008 will refuse to apply. Decide which close is real per asset and date and"
  echo "    delete the other row by hand, or make them agree. Do not disable the check."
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
# `substr` reads them, so every FX-shaped row parses. Rows that look like a pair and do not
# match the shape are the interesting number — those are dropped rather than migrated, and
# they may be rate data someone cares about.
fx=$(count "FX-shaped price rows" "
  select count(*) from historical_prices where upper(symbol) ~ '^[A-Z]{6}=X\$'")
fx_pairs=$(count "distinct currency pairs" "
  select count(distinct (upper(substr(symbol, 1, 3)), upper(substr(symbol, 4, 3))))
    from historical_prices
   where upper(symbol) ~ '^[A-Z]{6}=X\$'")
echo "ok   $fx FX-shaped row(s), $fx_pairs distinct pair(s) — every one parses and is copied"
echo "     to fx_rates with the pair in currency codes"

near_misses=$(count "FX-like rows that do not parse" "
  select count(*)
    from historical_prices
   where upper(symbol) like '%=X'
     and upper(symbol) !~ '^[A-Z]{6}=X\$'")
if [ "$near_misses" != "0" ]; then
  echo "NOTE — $near_misses row(s) end in '=X' but do not parse as a currency pair. They are"
  echo "       NOT migrated to fx_rates and 0009 drops them. First 10:"
  q "select format('%s %s = %s', symbol, date, quote_literal(close_price))
       from historical_prices
      where upper(symbol) like '%=X'
        and upper(symbol) !~ '^[A-Z]{6}=X\$'
      order by symbol, date
      limit 10" | sed 's/^/    /'
else
  echo "ok   no row ends in '=X' without parsing as a pair"
fi

echo "AUDIT COMPLETE — 0008 will $([ "$conflicts" = "0" ] && echo apply || echo 'REFUSE to apply') on $DATABASE_URL"
exit 0
