#!/usr/bin/env bash
# Pricing-seam gate (#37): the test suite must not be able to reach the live
# pricing provider, and no module but the resolver's own — and the process's own
# wiring — may build an OpenFIGI client.
#
# Rule 1. Nothing outside `src/main.rs` constructs a `CurrencyService` with the
# default provider URL. Tests build one through `offline_pricing_service()`, which
# points at the local stand-in in `src/test_provider.rs`.
#
# Rule 2. Nothing outside `src/services/identity.rs` and `src/main.rs` constructs an
# `OpenFigiResolver`. That module owns the type and the unit test that builds one, and
# `src/main.rs` builds the one the process runs on — every other consumer takes an
# `Arc<dyn IdentityResolver>`, so a second construction site is either a test reaching
# api.openfigi.com or a second client whose request building can drift from the one
# `OpenFigiResolver` parses the response with. `src/main.rs` is listed because it is
# where the production wiring lives; it is one line, and a test that wants a resolver
# builds a `FakeResolver` instead.
#
# Why static rather than a grep over `cargo test` output. The first version of this
# gate searched test output for the provider's hostname, and it was wrong quietly:
# the service logs a URL only when a request *fails*, so a test that reached Yahoo
# and got a price printed nothing and the gate passed. Verified by experiment — a
# throwaway test that fetched a real AAPL price passed the gate. A check blind to the
# success path is not a check. This one reads the source, where the choice is made.
#
# Prints what it inspected, per rule. A gate that silently inspects nothing is worse
# than no gate — same rule as `check_access_gate.sh`.

set -uo pipefail
cd "$(dirname "$0")/.."

failed=0

# --- Rule 1: the live pricing provider -------------------------------------------
ALLOWED_PRICING="src/main.rs"

checked=$(grep -rl "CurrencyService" src tests --include='*.rs' | wc -l | tr -d ' ')
echo "files mentioning CurrencyService: $checked"
if [ "$checked" = "0" ]; then
  echo "GATE FAILED — inspected nothing; the source layout changed under this script"
  exit 1
fi

pricing_matches=$(grep -rn "CurrencyService::new()" src tests --include='*.rs' \
  | grep -v "^${ALLOWED_PRICING}:" \
  | grep -vE ':[0-9]+: *(//|///|//!)')

if [ -z "$pricing_matches" ]; then
  echo "live-provider constructions outside ${ALLOWED_PRICING}: 0"
else
  echo "GATE FAILED — live-provider construction outside ${ALLOWED_PRICING}:"
  echo "$pricing_matches"
  echo
  echo "Use offline_pricing_service() (tests/common/mod.rs, or crate::offline_pricing_service()"
  echo "for unit tests inside src/) so the provider is the local stand-in."
  failed=1
fi

# --- Rule 2: OpenFIGI client construction ----------------------------------------
#
# `src/main.rs` is not exempt as a *file*. It may hold exactly one construction — the one the
# process runs on — and that number is asserted below, because a file-level exemption is a
# door a second client walks through unnoticed.
ALLOWED_RESOLVER="src/services/identity.rs src/main.rs"
# `grep -v` reads one pattern, so the list above becomes an alternation here rather than
# two flags. Written this way because the failure message prints the list as an operator
# would read it, and a pattern is not that.
RESOLVER_ALLOWED_PATTERN="^($(echo "$ALLOWED_RESOLVER" | tr ' ' '|')):"

resolver_checked=$(grep -rl "OpenFigiResolver" src tests --include='*.rs' | wc -l | tr -d ' ')
echo "files mentioning OpenFigiResolver: $resolver_checked"
if [ "$resolver_checked" = "0" ]; then
  echo "GATE FAILED — inspected nothing; no source file names OpenFigiResolver"
  failed=1
fi

# The one-line exemption, counted. `grep -c` answers 0 with exit 0 and "no lines" with exit
# 1; anything above 1 is grep itself failing (a missing file, an unreadable one), which must
# not read as "zero constructions".
main_constructions=$(grep -c "OpenFigiResolver::new(" src/main.rs)
main_count_status=$?
echo "src/main.rs OpenFIGI constructions: ${main_constructions:-0}"
if [ "$main_count_status" -gt 1 ]; then
  echo "GATE FAILED — could not count the constructions in src/main.rs (grep exit $main_count_status)"
  failed=1
elif [ "${main_constructions:-0}" != "1" ]; then
  echo "GATE FAILED — src/main.rs must build exactly one OpenFIGI client, found ${main_constructions:-0}"
  echo
  echo "Take an Arc<dyn IdentityResolver> instead of building a client"
  echo "(crate::services::identity::offline_identity_resolver() in a debug build). The"
  echo "production wiring in src/main.rs is the one exception; it is listed in"
  echo "ALLOWED_RESOLVER above."
  failed=1
fi

# Each stage's status is checked rather than trusted. `grep -v` with a malformed pattern
# exits 2 and prints nothing, and "nothing" is what a clean inspection looks like — so an
# unfiltered scan left the gate printing 0 and passing. `set -uo pipefail` alone does not
# close this: pipefail reports the *rightmost* non-zero status, and the last `grep -v` in a
# pipeline fed an empty list exits 1 (no match), which a `$?` test cannot tell from success.
resolver_all=$(grep -rn "OpenFigiResolver::new(" src tests --include='*.rs')
resolver_scan_status=$?
if [ "$resolver_scan_status" -gt 1 ]; then
  echo "GATE FAILED — the construction scan errored (grep exit $resolver_scan_status); refusing to report a clean inspection"
  exit 1
fi

resolver_outside=$(printf '%s\n' "$resolver_all" | grep -vE "${RESOLVER_ALLOWED_PATTERN}")
resolver_filter_status=$?
if [ "$resolver_filter_status" -gt 1 ]; then
  echo "GATE FAILED — the allowlist filter did not run (grep exit $resolver_filter_status); refusing to report a clean inspection"
  exit 1
fi

resolver_matches=$(printf '%s\n' "$resolver_outside" | grep -vE ':[0-9]+: *(//|///|//!)')
resolver_comment_status=$?
if [ "$resolver_comment_status" -gt 1 ]; then
  echo "GATE FAILED — the comment filter did not run (grep exit $resolver_comment_status); refusing to report a clean inspection"
  exit 1
fi

if [ -z "$resolver_matches" ]; then
  echo "OpenFIGI client constructions outside ${ALLOWED_RESOLVER}: 0"
else
  echo "GATE FAILED — OpenFIGI client construction outside ${ALLOWED_RESOLVER}:"
  echo "$resolver_matches"
  echo
  echo "Take an Arc<dyn IdentityResolver> instead of building a client"
  echo "(crate::services::identity::offline_identity_resolver() in a debug build). The"
  echo "production wiring in src/main.rs is the one exception; it is listed in"
  echo "ALLOWED_RESOLVER above."
  failed=1
fi

if [ "$failed" = "0" ]; then
  echo "GATE PASSED"
  exit 0
fi
exit 1
