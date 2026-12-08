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
#   1. a price or split-sync call receives `asset.symbol` directly, or receives a local that
#      holds it;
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
#   * The label reaches a call by three spellings, and all are matched: a `.symbol` field
#     access on any receiver in the argument list (not just one spelled `asset`), a local
#     whose right-hand side *is* such an access — `let s = &row.symbol;`,
#     `let upper = holding.symbol.to_uppercase();` — with no `provider_symbols` in that
#     right-hand side, and a destructured field — `let Asset { symbol, .. } = asset;`. The second rule exists because hoisting is the natural refactor and the correct code
#     already has that shape (`stats_engine.rs`: `let fetch_as = provider_symbols.get(&asset.id)
#     …unwrap_or(&asset.symbol)`), so the only textual difference between correct and broken is
#     whether the resolver is on the right-hand side. A longer expression that merely mentions
#     the label (`let summary = TaxLotEngine::calculate_lots(&asset.symbol, …)`) is not
#     collected: it is a display value or a replay, not a symbol a price call could be handed
#     by mistake. Limits of the rule: names are per file and not per scope, so a local of the
#     same name declared earlier in another function is reported too (fail-closed); a local
#     that starts as the label and is reassigned to the resolved symbol later is reported as
#     well — compute the resolved symbol in the `let` instead; and an alias of the asset itself
#     (`let a = asset;` then `a.symbol`) is seen only as `asset.symbol` if it is spelled that way.
#     A right-hand side spread across lines is read to its `;`, so a wrapped hoist is still seen.
#   * Parentheses are counted, not lexed, so a `(` or `)` inside a string literal or a comment
#     inside an argument list is not what the counter thinks it is. Both directions are
#     possible and they are not symmetric: a stray `)` can end the argument list early and
#     hide a label behind it (a false pass), while a comment inside a correct call that
#     mentions `asset.symbol` is read as an argument (a false failure). An argument list that
#     never balances FAILS the gate rather than being skipped, the same way the access gate
#     fails closed on shape instead of meaning; the early-`close` direction is the one this
#     script cannot catch without a lexer.
#   * An argument list or a `let` statement that does not close within 40 lines is unreadable,
#     and an unreadable argument list fails; an unreadable `let` is skipped rather than guessed
#     at.
#   * Comments are not stripped, so a commented-out call is flagged. Deliberate: a commented
#     price call names the same decision and is one edit away from being live. In the hoist
#     scan, only a `let` whose line starts with `//` is skipped. A `/* … */` block is read as
#     code, and so is a trailing `// let t = &asset.symbol;` on a line with no `let` before it,
#     so either can inject a name.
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

# The calls that fetch market data: the `CurrencyService` methods the price and split-sync
# paths use, the local helper that buffers two of them for the dated report, and
# `identity::priceability` (the create-time probe, which buffers `get_price` the same way), so
# a label wrapped inside either helper is caught at the helper's own call site.
#
# `get_price` and `get_historical_prices` take the **asset** first and a symbol second. The asset
# is the cache key; the symbol is still what the provider is asked for, so it is still a symbol
# and still must not be the label — which is why the rule reads the argument list rather than
# the signature.
#
# The `_by_symbol` names were the pre-split API. They are deleted from `src/`, so they are
# deleted from this list too: the per-name floor below fails on a name with no call site, and a
# rule about an API that no longer exists is a rule that cannot apply.
#
# Three names are deliberately absent, for two different reasons:
#   * `get_rate` and `get_historical_rates` take currency codes. A pair of codes has no ISIN and
#     no resolved spelling, so a symbol cannot reach them and there is nothing here to read.
#   * `prices_from_db` takes an `asset_id` and no symbol at all — that is the key change of the
#     split, not an omission. A rule about a symbol argument cannot apply to a call that has
#     none, and listing it would fail the per-name floor below for the wrong reason.
CALLS='get_price|get_historical_prices|resolve_close|sync_splits_for_asset|priceability'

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
echo "files mentioning a price or split-sync call: $files"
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
hoisted_count=0
hoisted_list=""
declare -A sites_per_name=()

while IFS=$'\t' read -r state where name local_name; do
  [ -n "${state:-}" ] || continue
  case "$state" in
    OK|VIOLATION|LEAKED)
      call_sites=$((call_sites + 1))
      sites_per_name["$name"]=$(( ${sites_per_name["$name"]:-0} + 1 ))
      if [ "$state" = "VIOLATION" ]; then
        violations=$((violations + 1))
        hits="${hits}${where}  ${name}( — handed the label"$'\n'
      elif [ "$state" = "LEAKED" ]; then
        violations=$((violations + 1))
        hits="${hits}${where}  ${name}( — handed \`${local_name}\`, which holds the label"$'\n'
      fi ;;
    HOISTED)
      hoisted_count=$((hoisted_count + 1))
      hoisted_list="${hoisted_list}  ${where}  ${name}"$'\n' ;;
    UNREADABLE)
      echo "  UNREADABLE $where  ${name}( — argument list did not close within 40 lines"
      fail=1 ;;
  esac
done < <(for f in "${FILES[@]}"; do
  awk -v calls="$CALLS" '
    BEGIN { n = split(calls, names, "|") }

    # Is `tok` a whole identifier in `text`? `fetch_as` must not match `fetch_asset`.
    function mentions_token(text, tok,   start, p, before, after) {
      start = 1
      while (start <= length(text)) {
        p = index(substr(text, start), tok)
        if (p == 0) return 0
        p = start + p - 1
        before = (p > 1) ? substr(text, p - 1, 1) : ""
        after = substr(text, p + length(tok), 1)
        if (before !~ /[A-Za-z0-9_]/ && after !~ /[A-Za-z0-9_]/) return 1
        start = p + 1
      }
      return 0
    }

    { L[NR] = $0 }
    END {
      # Pass 1 — locals that hold the label, with no resolution on the right-hand side.
      # `provider_symbols` in the RHS is the only textual difference between the legitimate
      # fallback and a hoisted label, and hoisting is the shape the correct code already has.
      for (i = 1; i <= NR; i++) {
        if (L[i] ~ /^[ \t]*\/\//) continue
        if (!match(L[i], /let[ \t]+(mut[ \t]+)?[A-Za-z_][A-Za-z0-9_]*[ \t]*(:[^=;]*)?=/)) continue
        if (RSTART > 1 && substr(L[i], RSTART - 1, 1) ~ /[A-Za-z0-9_]/) continue
        seg = substr(L[i], RSTART, RLENGTH)
        sub(/[ \t]*=$/, "", seg)
        # `let s: &str = …` is the same local as `let s = …`, so the type annotation is
        # stripped before the name is read rather than treated as part of it.
        sub(/^let[ \t]+/, "", seg)
        sub(/^mut[ \t]+/, "", seg)
        sub(/[ \t]*:.*$/, "", seg)
        sub(/[ \t]+$/, "", seg)
        id = seg
        if (id == "") continue
        rhs = substr(L[i], RSTART + RLENGTH)
        k = i; done = (index(rhs, ";") > 0)
        while (!done && k < NR && k < i + 40) {
          k++; rhs = rhs " " L[k]; done = (index(rhs, ";") > 0)
        }
        # No `;` inside the window: the statement was not read, so no name is guessed at.
        if (!done) continue
        rhs = substr(rhs, 1, index(rhs, ";"))
        # The local has to *be* the label — `let s = &row.symbol;`, `let upper =
        # holding.symbol.to_uppercase();`. A longer expression that merely mentions the label
        # (`let summary = TaxLotEngine::calculate_lots(&asset.symbol, …)`) is a display or a
        # replay, not a symbol a price call could be handed by mistake, and collecting it
        # would flood the set with every statement that shows the label.
        #
        # The receiver is any identifier, not the literal `asset`: a fold that renames it
        # (`for holding in assets`, `let a = asset`) or destructures it must not take the
        # label out of the sight of the gate.
        if (rhs ~ /^[ \t&*]*[A-Za-z_][A-Za-z0-9_]*[.]symbol/ && rhs !~ /provider_symbols/) {
          hoisted[id] = i
          printf "HOISTED\t%s:%d\t%s\n", FILENAME, i, id
        }
      }

      # Pass 1b — a destructured field: `let Asset { symbol, .. } = asset;` binds the label
      # to a bare name that no `.symbol` access would reveal. The `let` shape is a different
      # match from Pass 1 (the pattern is before the `=`), so it is scanned separately
      # rather than weakening the identifier rule in Pass 1.
      for (i = 1; i <= NR; i++) {
        if (L[i] ~ /^[ \t]*\/\//) continue
        if (!match(L[i], /let[ \t]+[A-Za-z_][A-Za-z0-9_]*[ \t]*[{][^}]*[}]/)) continue
        pattern = substr(L[i], RSTART, RLENGTH)
        if (pattern !~ /(^|[{,])[ \t]*symbol[ \t]*(,|[}]|:)/) continue
        eq = index(substr(L[i], RSTART), "=")
        if (eq == 0) continue
        rhs = substr(L[i], RSTART + eq)
        k = i; done = (index(rhs, ";") > 0)
        while (!done && k < NR && k < i + 40) {
          k++; rhs = rhs " " L[k]; done = (index(rhs, ";") > 0)
        }
        if (!done) continue
        rhs = substr(rhs, 1, index(rhs, ";"))
        # Only a destructuring of the asset itself: `let Foo { symbol, .. } = other;` binds
        # a field of another object, which this gate has no business reading as the label.
        if (rhs ~ /(^|[^A-Za-z0-9_])asset([^A-Za-z0-9_]|$)/ && rhs !~ /provider_symbols/) {
          hoisted["symbol"] = i
          printf "HOISTED\t%s:%d\t%s\n", FILENAME, i, "symbol"
        }
      }

      # Pass 2 — the calls.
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
        leak = ""
        # Any receiver, not just `asset`: `holding.symbol`, `a.symbol`, `row.symbol`.
        if (argtext ~ /[A-Za-z_][A-Za-z0-9_]*[.]symbol/) {
          leak = "direct"
        } else {
          # A local declared before or on this line that holds the label and never touched the
          # resolver. Declared later, it belongs to another scope and is not this argument.
          # `<=` so a `let s = &asset.symbol; svc.get_price(s, …)` line is caught too.
          for (id in hoisted) {
            if (hoisted[id] <= li && mentions_token(argtext, id)) { leak = id; break }
          }
        }
        if (leak == "direct") {
          printf "VIOLATION\t%s:%d\t%s\t\n", FILENAME, li, name
        } else if (leak != "") {
          printf "LEAKED\t%s:%d\t%s\t%s\n", FILENAME, li, name, leak
        } else {
          printf "OK\t%s:%d\t%s\t\n", FILENAME, li, name
        }
        # Resume after the matching `)`, which may be on a later line.
        li = j; col = c + 1
      }
    }
  ' "$f"
done)

echo "call sites inspected: $call_sites"
echo "locals holding the label with no resolution on the right-hand side: $hoisted_count"
if [ "$hoisted_count" -gt 0 ]; then
  printf '%s' "$hoisted_list"
fi
if [ "$call_sites" -eq 0 ]; then
  echo "GATE FAILED: inspected nothing — no call site in src/ matched, so rule 1 held vacuously"
  exit 1
fi

# One name in the list that matches no call site is that name ungated, and the file-level
# floor above cannot see it: the other names keep the count up. The counts include
# `#[cfg(test)]` call sites inside `src/` — `get_price` is two production sites and two in
# `currency_service.rs`'s own tests — so this floor says the name still names something, not
# that a production path still calls it.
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
