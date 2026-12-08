# An ISIN with several listings is answered with the listings

> **Superseded 2026-12-08 (in part):** the import preview's listing picker shipped in
> `v0.1.0-M8` and sends the listing's `mic`, which `candidates[]` now carries; the Add Asset
> form still has no picker. The *picker is slice 2* paragraph below, and the sample body (which
> has no `mic` and no `candidates`), are therefore out of date. See
> `docs/release-notes/2026-12-08-price-table-split-and-identity.md`.

Branch `docs/pricing-identity-spec`.

## What a user will notice

**Looking up a fund quoted on many venues no longer pre-fills an instrument nobody chose.**
`IE00BK5BQT80` — Vanguard FTSE All-World — is listed 179 times. The Add Asset form used to
fill its Symbol and Name from a single answer the API had guessed, and Save would store it.
It now leaves both fields empty and says so, naming the count:

> This ISIN is listed 179 times (VWCE.DE, VWCE.F, VWCE.AS, …) — a listing must be chosen.
> The listing picker is not built yet, so enter the symbol directly.

**Editing the ISIN after a lookup clears what the previous one filled.** Look up
`US0378331005`, then change the ISIN to a fund with several listings: Symbol, Name and Asset
Type empty themselves (Asset Type back to `STOCK`), because the alternative was keeping `AAPL`
beside `IE00BK5BQT80` — or an ETF's type beside a hand-typed symbol — and letting Save store the
pair. The same happens for an ISIN neither provider knows, and for a lookup that failed rather
than answered: that case now says the lookup failed, instead of blaming the ISIN.

**A single-listing ISIN behaves exactly as before.** `US0378331005` still fills Symbol, Name
and Asset Type, in the same three fields, from the same provider data.

**The picker is slice 2.** Neither surface offers a list to click yet: the answer carries the
candidates, the UI does not render them. Until it does, the symbol is typed in, and the
message says that. Two things the picker will have to settle: a candidate carries
`provider_symbol` (`VWCE.DE`) and no human label, so it has to produce one, and
`exch_code` is OpenFIGI's exchange code rather than a MIC, so a chosen venue cannot be written
as one without a mapping.

## What changed for the API

`GET /api/assets/lookup` answers a wider body. `symbol`, `name` and `asset_type` are **nullable**
and there is a new `candidates` array; a caller that reads the old three fields and treats
them as non-null strings has to handle null now.

```json
{
  "symbol": null,
  "name": null,
  "asset_type": null,
  "candidates": [
    { "provider_symbol": "VWCE.DE", "exch_code": "GY", "name": "Vanguard FTSE All-World" },
    { "provider_symbol": "VWCE.F",  "exch_code": "GF", "name": "Vanguard FTSE All-World" }
  ]
}
```

- **`200` for an ambiguous ISIN, not `404`.** Several listings is an answer — the request was
  understood and the resolver replied. It used to fall through to Yahoo's first search result
  and answer `200` with *that* symbol, which is the guess this change removes.
- **`404` only when neither provider knows the ISIN**, and `400` still only for a malformed
  ISIN (12 alphanumeric characters, ISO 6166 check digit included).
- **`symbol` is the human label, `candidates[].provider_symbol` is the venue dialect.** For a
  Xetra listing those are `VWCE` and `VWCE.DE`; only the second is a symbol a price provider
  serves, which is why a candidate list is not a list of labels.
- **MCP `lookup_asset` answers the same body.** An ambiguous ISIN is a *successful* tool call
  carrying the candidates. It is deliberately not `refused("not_found")`: an agent told the
  ISIN does not exist cannot see the choice and will pick a symbol by itself. `not_found` is
  reserved for the ISIN neither provider knows, as before.

## What did not change

- **Failover, not redesign.** `UnknownSymbol`, `NoUniversalId`, `ProviderDown` and
  `RateLimited` from the resolver still fall through to Yahoo, and only `NotFound` after Yahoo
  also fails. The resolver is OpenFIGI only, so there is still nothing to hand a 429's
  `Retry-After` to.
- **ISIN validation, the `asset_type` vocabulary** (`STOCK`/`ETF`/`MUTUAL_FUND`/`CRYPTO`),
  the resolver behind both surfaces, and every write path.

## Deploy

No migration, no new environment variable, no schema change: `sqlx::migrate!` finds nothing to
do and the `.sqlx/` prepare cache is untouched because no query changed. Roll the backend image
and the frontend together, backend first. Neither order crashes, and neither is a state to run
in for long:

- **New frontend, old backend.** The old backend answers an ambiguous ISIN with Yahoo's first
  search hit — a non-null `symbol` — and no `candidates` field. The new frontend cannot tell
  that answer from a resolution, so it pre-fills that listing and Save stores it. Silently: the
  wrong instrument, with no message. (`result?.candidates ?? []` only keeps it from throwing.)
- **Old frontend, new backend.** The ambiguous answer carries three nulls and the new field,
  so the old form fills nothing and blocks Save without saying why.
