# An ISIN with several listings is answered with the listings

Branch `docs/pricing-identity-spec`.

## What a user will notice

**Looking up a fund quoted on many venues no longer pre-fills an instrument nobody chose.**
`IE00BK5BQT80` — Vanguard FTSE All-World — is listed 179 times. The Add Asset form used to
fill its Symbol and Name from a single answer the API had guessed, and Save would store it.
It now leaves both fields empty and says so, naming the count:

> This ISIN is listed 179 times (VWCE.DE, VWCE.F, VWCE.AS, …) — a listing must be chosen.
> The listing picker is not built yet, so enter the symbol directly.

**A single-listing ISIN behaves exactly as before.** `US0378331005` still fills Symbol, Name
and Asset Type, in the same three fields, from the same provider data.

**The picker is slice 2.** Neither surface offers a list to click yet: the answer carries the
candidates, the UI does not render them. Until it does, the symbol is typed in, and the
message says that.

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
and the frontend together. Neither order crashes: a stale frontend fills nothing from an
ambiguous answer and blocks Save with no explanation, and the new frontend against the old
backend sees no `candidates` and reports the ISIN as not found. Both are wrong quietly rather
than loudly, which is the reason to ship them as one release.
