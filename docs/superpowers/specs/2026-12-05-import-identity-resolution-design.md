# Identity resolution for the import paths

- **Date:** 2026-12-05
- **Status:** **Implemented 2026-12-05** — 17 commits, `8f90962^..326cf64` on
  `feat/import-identity-resolution-spec`, which is what `git log --oneline` counts over that
  range; the caret form is what makes the first of them, `8f90962`, part of the count. Thirteen are
  the task commits; four are the fix rounds the whole-branch review asked for. The design and plan
  documents sit below the range at `2399082` and `3a73b6e`.
- **Predecessors:** `2026-12-01-pricing-identity-design.md` — this is its **slice 2** (§6), the last
  of the four slices. Slices 1a, 1b and 3 (the price-table split) are on this branch. It answers
  **O10**, the one implementation question §14 still held open, and it consumes **O8**'s
  `candidates` array.
- **Review record:** every task was reviewed as it landed, then the whole branch was reviewed at
  `0ff7f0b`, which found one Critical and five Important findings — an unbounded candidate list that
  made staging refuse a batch, a venue edit that skipped create's ISIN validation and silently
  discarded one of its three input shapes, the missing isolation case §8 asked for, a staging
  pre-pass that spent provider requests it never paid for, and a lookup route still handing out the
  venue code the create path refuses. All six are fixed, each with a test that names the mutation it
  pins, and a scoped re-review of the fixes found one more hole in the same rule (a venue-only PATCH
  completing a pair another asset already held). Twelve gates green at `326cf64`. The findings and
  the rulings on them are in `.superpowers/sdd/2026-12-05-import-identity-resolution/progress.md`.
- **Scope:** the resolution endpoint, the write-boundary checks, the staging pre-pass, and the venue
  edit. **Not** D7's currency work — see §2.3, which defers it to its own spec.

Claims marked *measured* were run against the code at `f6de167` (the tip of the identity work) or
against the cached `k8s-titan` checkout, and say which.

## 1. Problem

§6 of the identity spec describes what an import preview must show. It closes itself with the
sentence that makes it unimplementable: *"every item needs a server round trip per asset; no
endpoint is named, no batch size is set against the 25/minute limit, and nothing defines a provider
that goes down mid-preview."* That is O10, and it is the whole of this spec.

*Measured*, four things about the current tree that the design has to fit:

1. **There is no server round trip to hang a preview on.** `CsvImportModal.tsx` parses and validates
   the CSV entirely in the browser and then POSTs one asset per request (`:118`) and one transaction
   per request (`:179`). Its preview is `validationReport`, computed client-side, whose only
   identity question is `unknownSymbols` — "is this symbol already in this portfolio". Nothing in
   that flow asks a provider anything.
2. **The MCP path resolves at the wrong end.** `apply_with_resolver` (`agent/staging.rs:1114`) runs
   an *advisory* resolve pre-pass **during apply**, and its own comment says a miss there means "an
   asset is written identity-less, never that the apply fails" (`:1102-1103`). So the human who
   reviews a staged batch sees no resolution, and the resolution happens after they have approved.
3. **A preview cannot persist identity for a new asset.** `asset_pricing_identity.asset_id` is
   `NOT NULL REFERENCES assets(id)` (`0007_asset_identity.sql:12`). In an import the asset does not
   exist at preview time, so there is no row to write. This closes a design branch before anyone
   spends effort on it: the preview is read-only for new assets, by schema, not by choice.
4. **No route in this application can record a human's venue choice.** `AssetUpdate`
   (`schemas.rs:132-134`) has exactly one field, `currency`. The `PATCH` route that would carry more
   already exists (`transactions.rs:126`). Meanwhile `source` has a `'human'` value
   (`0007:16`) and D3 makes a human's choice outrank the resolver permanently — a precedence rule
   protecting a state nothing can create.

And the constraint everything is priced against:

| | no key | free key |
| --- | --- | --- |
| `/mapping` requests | 25/min | 250/min |
| jobs per request | 10 | 100 |

*Measured:* the live deployment is on the **no-key** row. `apply/10-secrets/portfolio-prism-secrets.yaml`
in the cached `k8s-titan` checkout carries four keys — `OIDC_CLIENT_ID`, `OIDC_CLIENT_SECRET`,
`ROCKET_SECRET_KEY`, `DATABASE_URL` — and `apply/50-apps/portfolio-prism/portfolio-prism.yaml`'s
`env:` list names no `OPENFIGI` entry. So the ceiling is **250 ISINs/minute, shared process-wide**
between this endpoint, staging, `GET /api/assets/lookup`, and the repair command. (Cached ref, not
a live `kubectl get`; the values are sops-encrypted but the key names are cleartext.)

## 2. Goals and non-goals

### 2.1 Goals

- **G1.** One resolution primitive, one implementation, both import surfaces. The two surfaces
  drifting apart is the defect this slice exists to end, so a second implementation would be a
  regression dressed as progress.
- **G2.** A preview that says what it knows and what it does not. Per-item outcomes, never a
  whole-batch failure, and an explicit "unverified" that a human can read.
- **G3.** The provider is never asked twice for the same answer within a flow, and never asked for
  something the table already knows.
- **G4.** A human's venue choice becomes expressible, and is stored as a venue — not as a provider's
  spelling.
- **G5.** The shared rate window survives a browser. One user, or one retry loop, cannot spend the
  25/minute that staging and `lookup` also need.

### 2.2 Non-goals

- **No new identity storage.** `asset_pricing_identity` and `assets.exchange` are what 1a built;
  this slice writes them, it does not reshape them. No migration is expected (§9 says how to check).
- **No bulk backfill.** Anything larger than the endpoint's cap is `--reresolve-identity`'s job (§6).
- **No keyed-OpenFIGI work.** The fast path exists in `OpenFigiResolver::batch_size()` and stays
  unexercised until someone puts a key in the Secret.

### 2.3 Deferred: D7's currency work, to its own spec

§6 also asks the preview to show "the currency from the resolved quote", and names three sites that
guess today. *Measured*, at this tip: the importer's literal `currency: 'USD'`
(`CsvImportModal.tsx:125`); `detectCurrencyFromSymbol` (`PortfolioDetail.tsx:26`, called at `:553`),
whose final statement is an unconditional `return 'USD'` (`:37`) — so the "detection" is a list of
substring matches over a default that always lands on USD; and the backend's
`if create.currency.is_empty() { CurrencyService::detect_currency(&symbol) }` (`services/assets.rs:156-157`).
It is deferred here rather than left out, for one reason: **the resolver cannot supply it.**
`ResolveOutcome::Resolved` carries no currency, because OpenFIGI's mapping response carries none and
1a ships no adapter that does (`identity.rs:145-146`, D7). Fixing that means the Yahoo chart
envelope's `meta.currency`, which is a pricing-layer change with its own three-site inventory and its
own tests. Bundling it here would make one section serve two providers and two audits.

Consequence to state plainly: after this slice the preview still shows a guessed currency, and for
most instruments that guess is `USD`. Saying so is more than today's UI does.

## 3. Decisions

| # | Decision | Why |
| --- | --- | --- |
| D1 | One endpoint, both callers: `POST /api/assets/resolve-identity`. | §1's two surfaces otherwise drift, and the drift is the defect. |
| D2 | The priceability verdict lives at the **write boundary**, advisory, never at the preview. | One Yahoo call per created asset instead of one per row per render, and it covers the manual add form and the MCP path, not only CSV. |
| D3 | The create request carries `isin` and `exchange`. **Never** a provider symbol. | D1 of the identity spec: identity is `(isin, exchange)`, the provider symbol is derived and cached. Echoing the derived value back in makes the identity table writable by anyone holding a session cookie. |
| D4 | Cap 100 items per request; per-user bucket 10 req/min burst 10; process-wide 20 req/min; over budget answers `429` + `Retry-After`. | Keeps a browser inside the anonymous 25/min with headroom for staging and `lookup`. Long requests are not an option: a paced 300-row walk would die at nginx before it finished. |
| D5 | Outage is per-item, never whole-batch. | The resolver trait already promises it (`identity.rs:182-183`): "one rate-limited job must not discard the items that resolved". |
| D6 | The table is read before the provider. | O9 decided a resolution never expires. This is that decision applied to a second caller, not a new cache policy. |
| D7 | Staging resolves at **stage** time into the existing `preview` JSONB; approve re-resolves only what came back unverified. | The reviewer must see what the importer sees. `expires_at` bounds the resolution's life, so no TTL policy is invented. |
| D8 | `AssetUpdate` gains `isin` and `exchange`. Not `symbol`. | Makes D3 of the identity spec reachable. `symbol` stays out: the bundle is label-keyed (split spec G4), so a rename changes how a future restore matches rows. |
| D9 | The write-boundary probe warns; it never refuses. | §7's taxonomy says an import proceeds with no identity row when the provider is down. A refusing probe would contradict a decision that already shipped. |

## 4. The endpoint

### 4.1 Contract

```
POST /api/assets/resolve-identity
{ "items": [ { "client_ref": "row-7", "isin": "IE00BK5BZW86", "exchange": "XETR" } ] }
```

- `items` ≤ 100. Over the cap is a `422` naming the cap, not a silent truncation.
- `client_ref` is the caller's own label, echoed back verbatim. A preview has no asset id (§1.3) and
  resolver ordering is the only other way to line a result up with a row. It is opaque to the
  server: never interpolated, never a key.
- `exchange` is an ISO 10383 MIC or absent. It goes through `normalise_mic` (`identity.rs:107`), so a
  junk venue is a `400` naming the field — the same refusal 1a added, not a 500.
- An item with no `isin` is answered `no_universal_id`. It is not a validation error: a CSV row
  without an ISIN is ordinary, and the preview must show it as unresolved rather than reject the file.

Response, one entry per item, order preserved:

```
{ "items": [ { "client_ref": "row-7", "outcome": { "kind": "resolved",
                "provider_symbol": "VWCE.DE", "ticker": "VWCE", "name": "…", "security_type": "ETF",
                "rule": "isin+venue" } } ],
  "provider_status": "ok", "resolved": 57, "unverified": 3 }
```

`rule` is `source`'s vocabulary (`isin+venue`, `isin-unique`, `human` — `0007:16`) so the preview can
name the rule that produced an answer, which is what §6 asked for. `provider_status` is
`ok | rate_limited | down`, and `retry_after` appears beside it when the provider sent one.

### 4.2 The table before the provider

For an item whose `(isin, exchange)` already has an `asset_pricing_identity` row for an asset in the
caller's portfolio, answer from the table and issue no request. This is D6, and it is what makes a
re-import of an already-resolved database nearly free — the case that would otherwise be 30 requests
for nothing.

The lookup is by `(isin, exchange)` and not by asset, because at preview time the asset may not exist.
Where a row exists for a *different* asset holding the same `(isin, exchange)`, the answer is still
the same provider symbol — that is the whole premise of D1 in the identity spec — and the write path
stores its own row.

### 4.3 Budget

Anonymous: 25 requests/min, 10 jobs each. The endpoint's own arithmetic:

| | requests | against |
| --- | --- | --- |
| a 60-row CSV | 6 | fine |
| the 100-item cap | 10 | one user's whole minute |
| a 300-row file | 30 | over the per-user bucket, and over the shared window if repeated |

- **Per-user bucket: 10 req/min, burst 10.** One full-size preview per minute per user; a typical
  import costs 6. Over budget → `429` with `Retry-After`, and the UI shows the number instead of
  spinning.
- **Process-wide: 20 req/min** on this endpoint, leaving ~5 for staging and `GET /api/assets/lookup`
  inside the 25/min ceiling.
- Both are new machinery. *Measured:* there is **no** rate limiter anywhere in `src/` today — the
  only `RwLock<HashMap>` is the FX series cache (`currency_service.rs:311`). The OIDC spec promised
  a per-user bucket on `lookup` and it was never built, so this is the first one and it should be
  written as a small reusable seam rather than inline in a handler.
- In-process and per-replica. `replicas: 1` on the live deployment makes that true today; a second
  replica doubles the spend, and §10 says so rather than pretending the bucket is global.

### 4.4 Outage

Per-item, per D5. `rate_limited` and `provider_down` are outcomes on their items, the items that
resolved stay resolved, and the preview says *"57 of 60 resolved, 3 unverified: OpenFIGI rate
limited, retry in 12s"*. Nothing about an import is blocked by a provider being down — §7's import
column says *proceed, no row* for `ProviderDown` and `RateLimited`, and a preview that refuses to
render because a third party is having a bad minute would be a worse product than the one that
ships a wrong ticker.

An unverified row is **not** a silent pass. The preview marks it, and the create path (§5) resolves
again, so an unverified row is a row that gets asked about again before it is stored.

## 5. The write boundary

### 5.1 Resolution

`POST /api/portfolios/<id>/assets` and the staged apply resolve from `(isin, exchange)` server-side
and store the result with `source` set by where the venue came from: `'human'` when the request or
the staged row carried a venue the human chose, `'isin+venue'` or `'isin-unique'` when the resolver
derived it. `insert_with_identity` already takes this path (1a); this slice adds the callers, not the
mechanism.

No endpoint in this design accepts a provider symbol from a client. D3. The mutation test in §9 is
the thing that keeps it true.

### 5.2 The priceability probe

One Yahoo chart call per **created** asset, through `classify_chart_failure` (`currency_service.rs:434`),
which is the seam that makes "Yahoo has never heard of this" distinguishable from "Yahoo is down" —
the distinction the roadmap's step 1 existed to create. It answers a warning naming the symbol it
tried, carried on the create response, and it never refuses the create (D9).

Cost, stated: this is the only place slice 2 touches Yahoo, it is one call per asset rather than one
per previewed row, and Yahoo's limits are undocumented — §5.3 of the identity spec records Yahoo
rate-limiting this workspace's egress twice mid-measurement. A probe that times out or 429s is
`provider_down`: no warning shown, the asset is created, and the report will fail later exactly as it
does today. The probe improves the common case and never worsens it.

## 6. Staging, and what belongs to the repair command

`POST /api/staged-batches` runs the same resolver in a pre-pass and writes per-row outcomes into the
existing `preview` JSONB (`0004_agent_staged_batch.sql:27`). `GET /api/staged-batches/<handle>`
answers the §4.1 shape from it, so the picker has a home on that surface. `approve` re-resolves only
rows stored unverified or missing, so a provider that was down at stage time gets a second chance
without re-asking anything already answered.

Three consequences, named because they are behavior changes to a merged feature:

- **Staging acquires a provider dependency it does not have today.** Staging gets slower by the
  resolver's latency, and it can answer "3 rows unverified". It still never refuses to stage —
  §7 again — and the mutation test is "staging with the provider down stages everything and every row
  says unverified".
- **The batch's `expires_at` is the resolution's lifetime.** No TTL policy is invented, and O9's
  no-expiry decision is untouched: the row that outlives the batch is written at approve, not at stage.
- **`apply_with_resolver`'s advisory pre-pass stays advisory.** It is the last line, not the first.
  The `NoopResolver` path (`staging.rs:1055-1066`) that writes identity-less assets is unchanged,
  because a caller that stages without a resolver still has to survive.

**The line under the cap.** The endpoint serves previews. Anything bigger is
`--reresolve-identity`'s: it runs off the HTTP path, is idempotent, takes one transaction per chunk
(`repair.rs:229`), and is where the `Retry-After` sleep §5.3 says the caller owes actually gets
written — `resolve_many` iterates chunks with no sleep (`identity.rs:356-359`), and this spec does
not change that on the HTTP path, because a sleeping handler is the nginx timeout. The cutover
runbook gains one line: a reimport of an existing database is the repair command, not the import
preview.

## 7. The venue edit

`AssetUpdate` gains `isin` and `exchange`, both optional, both validated the way create validates
them. Writing a venue re-resolves and stores `source='human'`. `symbol` is not added, and the route
keeps refusing it — the reason changed but the answer did not: the split made `asset_prices`
asset-keyed, so the old warning ("renaming silently detaches price history") is now false, while the
bundle's label-keyed shape (split spec G4) is the live reason a rename still changes behaviour.

This is the first thing in the application that can write `source='human'`, which makes D3 of the
identity spec — a human's listing choice outranks the resolver permanently — reachable instead of
theoretical. It is also the fix path for the row that started the investigation: a stored `GTQ1` with
no venue, which `--reresolve-identity --force` cannot help, because it only re-resolves rows whose
identity is not a human's and only re-resolves something with an ISIN to ask about.

## 8. Artifacts and inventories a new route owes

- `docs/openapi/openapi.json` regenerated with `cargo run --bin backend_rust -- --print-openapi`.
- `tests/route_coverage_test.rs`: the new route added to `PROTECTED_ROUTES`, and its access level
  declared. That test fails on a mounted route missing from the document or from the inventory.
- `scripts/check_access_gate.sh`: the handler takes `AuthedUser` and calls `require*` before any
  `WHERE id` (rules A, B, C). It resolves a portfolio's assets, so it is a resource route, not one
  of the six that check no id.
- `tests/isolation_test.rs`: one case — a caller cannot resolve against another tenant's `(isin,
  exchange)` in a way that reveals that tenant's rows. The endpoint answers from the public provider
  for unknown pairs, so the leak to test is the §4.2 table read.
- **No migration expected.** If the design needs one, that is a signal the shape is wrong: §4.2 reads
  existing columns, §6 writes existing JSONB, §7 extends a payload.

## 9. Verification

Twelve backend gates in `AGENTS.md`'s order, plus:

| Test | Proves |
| --- | --- |
| `resolve_identity_test.rs` | per-item outcomes survive a mixed batch; ordering and `client_ref` round-trip; the 100-item cap answers 422; a junk MIC answers 400 naming the field |
| the same file, provider down | every item answers `provider_down`, `provider_status: "down"`, nothing is written, and the response is a 200 — not a 5xx |
| the same file, rate limited | `retry_after` carried through; a second call inside the bucket answers 429 with `Retry-After`, and the counter is per user |
| table before provider | an `(isin, exchange)` already in `asset_pricing_identity` answers with **zero** provider calls — asserted with the fake resolver's call count, not by timing |
| `identity_write_test.rs` (new; the write seam's existing home is `write_seam_test.rs`) | create stores `source='human'` when the human chose the venue, and the response names the provider symbol it stored |
| the mutation test D3 needs | a request body carrying `provider_symbol` is rejected or ignored **and the test fails if the field starts being honoured** — this is the guard against the client-echo design that was rejected |
| `staged_batches_route_test.rs`, `staging_test.rs`, `apply_test.rs` | staging with the provider down still stages everything, every row says unverified; approve re-resolves only unverified rows |
| `transactions_test.rs` | the `PATCH` route already tested there (`:277`) gains: sets `isin`/`exchange`, re-resolves, writes `source='human'`, and still refuses `symbol` |
| priceability probe | `UnknownSymbol` warns and creates; `ProviderDown` warns nothing and creates; the two are not conflated — the exact confusion `classify_chart_failure` exists to prevent |
| frontend | the picker renders `candidates` and stores a venue, not a ticker; an unverified row is visibly unverified |

## 10. Risks

- **The bucket is per-replica.** True today at `replicas: 1`; a second replica doubles the spend and
  the 20/min becomes 40/min against a 25/min window. If this app ever scales out, the budget moves to
  something shared or the endpoint starts refusing its own traffic.
- **Yahoo's limits are unknown, not generous.** The probe is one call per created asset and a large
  import can still draw a 429. The failure mode is a missing warning, which is today's status quo.
- **Staging got slower and gained a dependency.** A user staging a batch now waits on OpenFIGI. The
  mitigation is the cap and the per-item shape, not a promise about latency.
- **`rule` is display text with a schema's vocabulary.** If `source`'s `CHECK` ever gains a value, the
  preview must not invent a sentence for it. Pin the enum in the response test.
- **Two providers, one preview.** Identity comes from OpenFIGI, priceability from Yahoo, and they can
  disagree. The design keeps them in different places (§4 versus §5) so a disagreement is visible
  rather than averaged.
- **The table read is global, not portfolio-scoped.** §4.2 scoped the lookup to "an asset in the
  caller's portfolio"; the implementation reads `asset_pricing_identity` for every caller, on purpose.
  The reasoning is D1's: `(isin, exchange)` names an instrument, not a holding, so a second tenant
  importing the same fund should not pay the provider for the answer the first one already bought. The
  disclosure is real and worth saying plainly — a `source='human'` row written by one tenant is served
  to another, labelled `rule: "human"` — which is why §8's isolation case exists: it pins that the
  answer carries the provider symbol and the rule and nothing else, no asset id, no portfolio id, no
  symbol, no name, no count of the rows the join matched.
- **The preview byte budget is a backstop now, not a client-fit guarantee.** This slice added a
  per-asset resolution array to the staging preview, and `MAX_PREVIEW_BYTES` moved from 16 KB to 24 KB
  to carry it. The measurements behind that move: the largest legal preview with **no** resolution on
  it was already 14,153 B against the old 16 KB cap — 13.6% under it, so it was already close to
  refusing a legal batch before this slice existed — and the largest legal preview with resolution is
  22,850 B, which is above the
  client's 20 KB truncation threshold. No value of the constant holds both properties any more, so the
  cap is now the guard against a future preview field that nothing bounds, and a preview past 20 KB
  says so as the first entry in `warnings` instead of being silently truncated in the middle. This is
  a pre-existing problem the slice made likely, not one it created.

## 11. Register

| # | Question | Answer |
| --- | --- | --- |
| R1 | **Is the 100-item cap right?** It is one user's whole minute against the anonymous window. A keyed Secret would make it a formality (100 items = 1 request). | **Carried forward as an operator decision.** Implemented as specified: 100 items per request. Current answer is **unchanged** — the cap stays 100 until a keyed Secret lands, at which point it is worth revisiting (100 items would be one keyed request). |
| R2 | **Does the MCP surface need a batch tool?** `lookup_asset` answers one ISIN. Staging now resolves in bulk, so the agent may never need it — but an agent that wants to preview before staging has only the per-item tool. | **Carried forward explicitly, not answered.** Nothing in this slice blocks on it. Staging resolves in bulk, so the agent may never need a batch tool; an agent that wants to preview before staging still has only the per-item tool. Recorded so it is not rediscovered as an omission. |
| R3 | **Who puts `OPENFIGI_API_KEY` in the Secret, and do we want to?** It changes the arithmetic from 250/min to 25,000/min and makes R1 moot. It also means a key in a sops-encrypted file in `k8s-titan`. | **Operator decision, and the current answer is unchanged: the deployment is anonymous.** No key is in the Secret, and the keyed `batch_size() == 100` path stays unexercised. |

| # | Answer |
| --- | --- |
| O10 | Answered by §4 (route, cap, budget, outage shape), §5 (write boundary), §6 (staging, and the line under the cap). |
| O8 | Consumed: `candidates` is the picker's input, and D8 gives it somewhere to be stored. |
| D7 | Deferred to its own spec (§2.3), with the reason measured rather than asserted. |
