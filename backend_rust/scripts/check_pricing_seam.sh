#!/usr/bin/env bash
# Pricing-seam gate (#37): the test suite must not be able to reach the live
# pricing provider, and no module but the resolver's own may build an OpenFIGI client.
#
# Rule 1. Nothing outside `src/main.rs` constructs a `CurrencyService` with the
# default provider URL. Tests build one through `offline_pricing_service()`, which
# points at the local stand-in in `src/test_provider.rs`.
#
# Rule 2. Nothing outside `src/services/identity.rs` constructs an `OpenFigiResolver`.
# That module owns the type and the unit test that builds one; every other consumer
# takes an `Arc<dyn IdentityResolver>`, so a second construction site is either a test
# reaching api.openfigi.com or a second client whose request building can drift from
# the one `OpenFigiResolver` parses the response with. `src/main.rs` is deliberately
# not on this list yet: Task 4's wiring adds it in the commit that introduces the
# construction, so the exception is made once, in review, instead of being inherited.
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
ALLOWED_RESOLVER="src/services/identity.rs"

resolver_checked=$(grep -rl "OpenFigiResolver" src tests --include='*.rs' | wc -l | tr -d ' ')
echo "files mentioning OpenFigiResolver: $resolver_checked"
if [ "$resolver_checked" = "0" ]; then
  echo "GATE FAILED — inspected nothing; no source file names OpenFigiResolver"
  failed=1
fi

resolver_matches=$(grep -rn "OpenFigiResolver::new(" src tests --include='*.rs' \
  | grep -v "^${ALLOWED_RESOLVER}:" \
  | grep -vE ':[0-9]+: *(//|///|//!)')

if [ -z "$resolver_matches" ]; then
  echo "OpenFIGI client constructions outside ${ALLOWED_RESOLVER}: 0"
else
  echo "GATE FAILED — OpenFIGI client construction outside ${ALLOWED_RESOLVER}:"
  echo "$resolver_matches"
  echo
  echo "Take an Arc<dyn IdentityResolver> instead of building a client"
  echo "(crate::offline_identity_resolver() in a debug build). The production wiring in"
  echo "src/main.rs is the one exception, and it joins ALLOWED_RESOLVER in the commit that"
  echo "introduces it."
  failed=1
fi

if [ "$failed" = "0" ]; then
  echo "GATE PASSED"
  exit 0
fi
exit 1
