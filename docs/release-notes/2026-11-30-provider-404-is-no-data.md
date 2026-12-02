# A symbol the provider has never heard of is no longer reported as an outage

> **Superseded 2026-12-01:** the behaviour described here changed in
> `docs/release-notes/2026-12-01-closed-positions-need-no-price.md`.

Branch `fix/pricing-404-not-found`.

## What a user will notice

**An unpriceable symbol stops asking for a retry.** `GET /api/portfolios/<id>/tax-summary`
answered `503 pricing provider unavailable: status 404 Not Found`, `retryable: true`, for a
symbol the provider has never known — and retrying it fails identically forever. It now
answers `422` with `missing_prices: ["GTQ1"]` and `retryable: false`, so the panel names the
holding instead of apologising for a provider that answered perfectly well.

**The fix is in the data, not in the provider.** The provider's not-found answer usually
means the stored ticker is the *broker's* rather than the *provider's*. Xetra's `GTQ1` is
Yahoo's `GTQ1.DE`. Give the asset a ticker the provider resolves, or record a price for it,
and the report is produced.

**A missing FX rate is named as a pair.** The same split applies to the currency leg: a pair
with no close near the date is a `422` carrying `missing_rates: [{"from": "USD", "to": "EUR"}]`,
not a `503`, and not dressed up as a missing price.

## Behaviour changes worth knowing about

- **The split is the provider's own answer, not a status code.** `404` *plus* Yahoo's chart
  error envelope (`chart.error.code == "Not Found"`, nested under `chart`) is `NoData`.
  Everything else stays an outage — a 5xx, and a 404 that does not carry that envelope. The
  last case matters: `YAHOO_BASE_URL` is configurable, and a proxy answers a plain 404 when
  the endpoint has moved. Retrying that is the right first guess, so it is not reclassified
  as missing data. The nesting is required for the same reason: a flat
  `{"error":{"code":"Not Found"}}` is another endpoint's shape, and guessing on it would
  turn a real outage into a confident "your symbol is wrong".
- **A 429 is still a retryable outage, but not through this code.** The retry loop consumes
  the rate limit itself and reports `Max retries exceeded` before any status is classified,
  so the classifier never sees a 429. Same user-visible answer, different path.
- **The envelope is parsed, not string-matched.** A body that merely contains `Not Found`, or
  a chart envelope whose `error.code` is anything else, is an outage. The status and the code
  are checked together.
- **Nothing else about the failure contract moved.** `retryable`, the `missing_*` caps and
  totals, the deadline's fail-closed 503, and the fallback to the stored price window during
  a real outage are all unchanged. `stats_engine` still treats both failures the same way —
  it prices from the stored closes — so portfolio history is unaffected.

## Deploy

No migration, no new environment variable, no schema change; `sqlx::migrate!` finds nothing to
do and the `.sqlx/` prepare cache is untouched because no query changed. Roll the backend
image and nothing else.

The underlying problem — one `assets.symbol` column serving four incompatible identities — is
recorded in `docs/roadmap/pricing-identity.md` and is not fixed here.
