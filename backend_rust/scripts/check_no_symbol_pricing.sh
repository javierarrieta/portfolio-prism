#!/usr/bin/env bash
# No-symbol-pricing gate (1b): a call that fetches market data is handed the resolved
# symbol, never the asset's label.
#
# The rule 1b establishes is not "never mention asset.symbol" — the fallback legitimately
# reads it, as
#     provider_symbols_for(pool, &ids).get(&asset.id).map(String::as_str).unwrap_or(&asset.symbol)
# is the ordinary state of every CSV-imported asset until slice 2 gives one an ISIN. The rule
# is "never hand it to a call that fetches market data". A label is not a symbol: the provider
# knows one listing per resolved symbol, and a label can name a different instrument in another
# portfolio — which is how a price got quoted for the wrong thing. So this gate looks for the
# argument at the call, not for the field anywhere.
#
# Three ways to fail, and the second and third exist because the first alone can pass
# vacuously:
#   1. a price, rate or split-sync call receives `asset.symbol` directly;
#   2. the scan inspected nothing — a pattern that matches no file, or a name in the list that
#      matches no call site, is a broken gate rather than a clean tree;
#   3. fewer than two call sites resolve through `provider_symbols_for(`, because rule 1 would
#      pass trivially in a tree whose price call sites had all been deleted.
#
# Why static rather than an integration test. A test can price one asset through one path;
# what has to hold is that *every* call site in `src/` is switched, including the ones nobody
# has written a test for yet. This reads the arguments where the choice is made.
#
# Known limits, stated rather than hidden:
#   * The label is matched by the spelling `asset.symbol`. An alias (`let a = asset;` then
#     `a.symbol`) reaches the call unseen. The call sites today carry the resolution in a
#     local named `fetch_as` / `price_symbol` / `split_symbol`, which is the shape this gate
#     protects; a new alias is where a reviewer has to look.
#   * Parentheses are counted, not lexed. A `(` or `)` inside a string literal or a comment
#     inside an argument list can close the scan early or make the list unreadable. An
#     unreadable argument list FAILS the gate rather than being skipped, the same way the
#     access gate fails closed on shape instead of meaning.
#   * An argument list that does not close within 40 lines is unreadable, and fails.
#   * Comments are not stripped, so a commented-out call is flagged. Deliberate: a commented
#     price call names the same decision and is one edit away from being live.
#   * A rename of a gated method fails rule 2 until the list below is updated. That is on
#     purpose: a rename that this list did not follow would take the method's call sites out
#     of the gate silently, and the one-line fix is here rather than in the code.
#   * `src/` only. `tests/` prices with literals against the local provider stand-in; that
#     seam is `check_pricing_seam.sh`'s subject, not this one's.
#
# Prints what it inspected. A gate that silently inspects nothing is worse than no gate —
# same rule as `check_access_gate.sh` and `check_pricing_seam.sh`.

set -uo pipefail
cd "$(dirname "$0")/.." || exit 1

# The calls that fetch market data: the `CurrencyService` methods the price, rate and
# split-sync paths use, plus the local helper that buffers two of them for the dated report,
# so a label wrapped inside that helper is caught at the helper's own call site.
CALLS='get_price|get_historical_prices|get_historical_prices_from_db|resolve_close|sync_splits_for_asset'

# Where the resolver lives. Its own module defines it; the rule is about its consumers.
RESOLVER_OWNER='src/services/identity.rs'

fail=0

# ---------------------------------------------------------------------------
# Stage 1 — did the scan see the call names at all?
#
# The floor before the rule: a misspelt name list would match nothing and the violation
# scan below would report a clean tree forever. `grep -r` exits 1 for "no match" and 2+ for
# "could not run"; those must not read the same.
# ---------------------------------------------------------------------------
file_list=$(grep -rlE "($CALLS)\(" src --include='*.rs')
scan_status=$?
if [ "$scan_status" -gt 1 ]; then
  echo "GATE FAILED: the call scan errored (grep exit $scan_status); refusing to report a clean inspection"
  exit 1
fi

files=$(printf '%s\n' "$file_list" | grep -c .)
echo "files mentioning a price, rate or split call: $files"
if [ "$files" -eq 0 ]; then
  echo "GATE FAILED: inspected nothing — no file under src/ mentions any call in:"
  echo "  $CALLS"
  exit 1
fi

mapfile -t FILES < <(printf '%s\n' "$file_list" | grep .)

# ---------------------------------------------------------------------------
# Rule 1 — a market-data call is not handed the label
#
# The argument list is read by walking parentheses from the call's opening `(` to its
# matching `)`, so a call whose arguments `rustfmt` wrapped across lines is read as one
# call. A line-based pattern would see only the line holding `(`, and a wrapped argument is
# exactly what a long call gets — a check blind to it would be blind to the shape the code
# takes once someone adds an argument.
# ---------------------------------------------------------------------------
call_sites=0
violations=0
hits=""
declare -A sites_per_name=()

while IFS=$'\t' read -r state where name; do
  [ -n "${state:-}" ] || continue
  case "$state" in
    OK|VIOLATION)
      call_sites=$((call_sites + 1))
      sites_per_name["$name"]=$(( ${sites_per_name["$name"]:-0} + 1 ))
      if [ "$state" = "VIOLATION" ]; then
        violations=$((violations + 1))
        hits="${hits}${where}  ${name}( — handed the label"$'\n'
      fi ;;
    UNREADABLE)
      echo "  UNREADABLE $where  ${name}( — argument list did not close within 40 lines"
      fail=1 ;;
  esac
done < <(for f in "${FILES[@]}"; do
  awk -v calls="$CALLS" '
    BEGIN { n = split(calls, names, "|") }
    { L[NR] = $0 }
    END {
      li = 1; col = 1
      while (li <= NR) {
        line = L[li]
        if (col > length(line)) { li++; col = 1; continue }
        # The earliest call name at or after the cursor on this line.
        bestpos = 0; best = 0
        for (k = 1; k <= n; k++) {
          p = index(substr(line, col), names[k] "(")
          if (p == 0) continue
          p = col + p - 1
          if (bestpos == 0 || p < bestpos) { bestpos = p; best = k }
        }
        if (bestpos == 0) { li++; col = 1; continue }
        name = names[best]
        before = (bestpos > 1) ? substr(line, bestpos - 1, 1) : ""
        # `my_get_price(` is a different function. `.get_price(` and bare `get_price(` are
        # calls; `fn get_price(` is the definition, which has parameters, not arguments.
        if (before ~ /[A-Za-z0-9_]/) { col = bestpos + length(name); continue }
        if (before != "." && substr(line, 1, bestpos - 1) ~ /fn $/) {
          col = bestpos + length(name); continue
        }
        depth = 1; argtext = ""; j = li; c = bestpos + length(name) + 1; closed = 0
        while (j <= NR && j <= li + 40) {
          src = L[j]
          while (c <= length(src)) {
            ch = substr(src, c, 1)
            if (ch == ")") {
              depth--
              if (depth == 0) { closed = 1; break }
            } else if (ch == "(") {
              depth++
            }
            argtext = argtext ch
            c++
          }
          if (closed) break
          argtext = argtext " "
          j++; c = 1
        }
        if (!closed) {
          printf "UNREADABLE\t%s:%d\t%s\n", FILENAME, li, name
          li = li + 1; col = 1
          continue
        }
        if (argtext ~ /asset[.]symbol/) {
          printf "VIOLATION\t%s:%d\t%s\n", FILENAME, li, name
        } else {
          printf "OK\t%s:%d\t%s\n", FILENAME, li, name
        }
        # Resume after the matching `)`, which may be on a later line.
        li = j; col = c + 1
      }
    }
  ' "$f"
done)

echo "call sites inspected: $call_sites"
if [ "$call_sites" -eq 0 ]; then
  echo "GATE FAILED: inspected nothing — no call site in src/ matched, so rule 1 held vacuously"
  exit 1
fi

# One name in the list that matches no call site is that name ungated, and the file-level
# floor above cannot see it: the other names keep the count up.
IFS='|' read -ra CALL_LIST <<< "$CALLS"
unseen=""
for call in "${CALL_LIST[@]}"; do
  seen=${sites_per_name["$call"]:-0}
  echo "  $call: $seen"
  [ "$seen" -eq 0 ] && unseen="$unseen $call"
done
if [ -n "$unseen" ]; then
  echo "GATE FAILED: no call site was inspected for:$unseen"
  echo "A gated name that matches nothing is a rule that silently stopped applying."
  fail=1
fi

if [ "$violations" -ne 0 ]; then
  echo "GATE FAILED: a call that fetches market data was handed the label:"
  printf '%s' "$hits"
  echo
  echo "Resolve the symbol first (§5.4) and pass that:"
  echo "  let fetch_as = provider_symbols.get(&asset.id).map(String::as_str).unwrap_or(&asset.symbol);"
  echo "then hand \`fetch_as\` to the call. The label belongs in the fallback and in the"
  echo "response's display fields, not in the lookup."
  fail=1
fi

# ---------------------------------------------------------------------------
# Rule 3 — the resolution is actually used
#
# Rule 1 is satisfied by every call site being deleted. This floor says the tree still
# resolves asset ids to provider symbols in at least two places: the price path and the
# split path are separate decisions, and a tree down to one has lost half the work.
# `provider_symbols_for(` in its own module is the definition, and a commented mention is
# prose, so both are filtered out; a filter that stopped matching would report zero and
# FAIL, not pass.
# ---------------------------------------------------------------------------
resolver_all=$(grep -rn "provider_symbols_for(" src --include='*.rs')
resolver_status=$?
if [ "$resolver_status" -gt 1 ]; then
  echo "GATE FAILED: the resolver scan errored (grep exit $resolver_status); refusing to report a clean inspection"
  exit 1
fi

uses=$(printf '%s\n' "$resolver_all" \
  | grep -v "^${RESOLVER_OWNER}:" \
  | grep -vE ':[0-9]+: *(//|///|//!)' \
  | grep -c .)

echo "call sites going through provider_symbols_for: $uses"
if [ "$uses" -lt 2 ]; then
  echo "GATE FAILED: fewer than two call sites resolve through provider_symbols_for"
  echo
  echo "The fallback \`.unwrap_or(&asset.symbol)\` is only legitimate because a resolution"
  echo "is attempted first. With no consumer of the resolver, rule 1 is vacuous."
  fail=1
fi

if [ "$fail" -ne 0 ]; then
  echo "GATE FAILED"
  exit 1
fi
echo "GATE PASSED"
exit 0
