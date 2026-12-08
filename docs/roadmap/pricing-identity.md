# One symbol cannot be four things

> **Superseded 2026-12-01:** the diagnosis here is superseded by
> `docs/superpowers/specs/2026-12-01-closed-position-pricing-design.md`.

Status: **superseded by a spec.** Recorded 2026-11-30, from a Degiro import on titan that
stored the Xetra ticker `GTQ1` and made the tax report answer
`pricing provider unavailable: status 404 Not Found`.

The design is `docs/superpowers/specs/2026-12-01-pricing-identity-design.md`. It keeps this
document's diagnosis and its step 1 (shipped as #92), and changes two of its three steps:

- **Step 3 is rejected as written.** `assets.pricing_symbol` puts a provider's naming
  scheme into the identity table. The spec resolves the provider symbol at runtime from
  `isin` + an ISO 10383 venue and caches it in a derived table, so no provider string is
  stored on `assets`.
- **Step 2 is confirmed and is bigger than described.** `historical_prices` holds FX pair
  rows as well as asset closes, so re-keying on `asset_id` forces the two apart.

Two things this document did not predict, both measured: one ISIN maps to 303 listings for
`US0378331005`, so ISIN alone cannot pick the listing traded; and `GTQ1.DE` is *also* not
a Yahoo symbol, so no suffix rule would have produced a price.

## The four jobs one string is doing

`assets.symbol` is simultaneously:

1. the human's name for the holding — what Holdings prints and what a statement quotes;
2. the identity inside a portfolio — `uq_assets_portfolio_symbol` is on
   `(portfolio_id, upper(symbol))` (`0006`);
3. the key into `historical_prices`, whose primary key is `(symbol, date)` and **not**
   `asset_id`;
4. the query string sent to the pricing provider.

Jobs 1–2 want what the *broker* calls it. Job 4 wants what *Yahoo* calls it. For a US
listing those are the same string, which is why the design got away with one column. For
anything else they are not: Xetra's `GTQ1` is Yahoo's `GTQ1.DE`, EODHD wants another form
again, and an FX pair is `EURUSD=X` rather than `EUR/USD`. One column for all four means
every non-US listing loses, and it loses quietly — the series comes back for a different
listing, or not at all.

## Why the obvious fix is the wrong one

**Rewriting `assets.symbol` into the provider's form.** Two reasons, both already written
down in this repository:

- `historical_prices` is keyed by the symbol string, so a rewrite silently detaches stored
  price history — no error, just an empty chart. This is the argument `0006` step (2) makes
  at length when it declines to normalize `symbol`, and it still applies.
- The uniqueness rule is an expression index on `upper(symbol)`. A rewrite can collide with
  a row that already carries the target form and refuse to apply, and `sqlx::migrate!` runs
  at startup, so a refusing migration is a crashloop with the reason in a container log.

**A pure function that guesses the suffix.** `to_yahoo(symbol) = symbol + ".DE"` is a table
of guesses dressed as a rule: `.DE`, `.MU`, `.BE`, `.SW`, `.L`, `.PA` — the right suffix is
a fact about where the security is listed, and nothing in the row says so. A wrong guess
now reads as "no data for GTQ1" instead of an outage, which is better, but it is still a
wrong guess; and the dangerous failure is not the 404, it is the 200 that returns the price
of a different listing.

## What would clear it

The order is load-bearing. Step 2 is a prerequisite for step 3, not a follow-up to it.

1. **Make a bad ticker legible.** Done by `classify_chart_failure`: Yahoo's own
   not-found envelope is `NoData`, so the report answers 422 naming the symbol rather than
   a retryable 503 naming Yahoo. Until a wrong ticker can be *distinguished* from a provider
   being down, nothing downstream can be validated, because the check cannot tell "bad" from
   "unreachable". Not yet covered: `sync_splits_for_asset` answers `Ok(0)` for *any*
   non-success, so a bad ticker reads as "no splits, all caught up" on that path — a wrong
   number rather than a legible failure. The pre-flight check below is what closes it; until
   then step 1 holds for the tax report and not for split sync.

2. **Re-key `historical_prices` on `asset_id`.** **Done** — it landed as the price-table
   split: `asset_prices` keyed by `asset_id` and `fx_rates` keyed by the pair, both created
   and backfilled by `0008`, with `0009` dropping the old table. What follows is the plan as
   it was written; the reasoning is kept, the work is not owed. While price history was keyed
   by a string that is also the human's name for the asset, any second identity added
   afterwards walks into the detach-on-rename trap above. The migration adds `asset_id`,
   backfills by joining on the uppercased symbol, and verifies per-asset row counts before
   the old key is dropped — the audit-before-applying discipline `0006` established, for the
   same crashloop reason.

3. **Add `assets.pricing_symbol`** (nullable), the provider-facing string, and resolve in
   the pricing layer as `pricing_symbol` when set, `symbol` otherwise. The format rules move
   into per-provider adapters — `yahoo_ticker()`, `eodhd_symbol()`, the `=X` pair rule — so
   the suffix logic is code with tests rather than data with no checks.

Then the write path stops inventing the value on its own: an import **proposes** a
`pricing_symbol` and shows it, and the human confirms or edits it. Silent normalization is
what produced this bug in a different guise.

## The check that makes it stick

Once the pricing identity is a field of its own, the write path can answer a question it
cannot answer today: *can this be priced?* One provider call at asset creation or import,
reporting yes/no and naming the symbol. That turns a tax-report failure three months later
into a warning at import time. It is only honest because of step 1 — the call has to be able
to tell "Yahoo has never heard of this" from "Yahoo is down", which is exactly the split
`classify_chart_failure` introduced.

## What is deliberately not proposed

- **ISIN as the canonical id.** It is the right cross-broker identifier and it is already a
  column, but it names a *fund*, not a *listing*: one ISIN, several exchange listings, and
  the series you want is the listing you actually traded. ISIN belongs in the resolution
  chain, where it disambiguates, not under the key.
- **One column per provider** (`yahoo_symbol`, `eodhd_symbol`, …). That is a schema change
  per provider. One `pricing_symbol` plus an adapter keeps the provider count out of the
  schema.
- **Normalizing on write from a suffix table.** See above.

## The same shape of problem elsewhere

This is the general form of a gap this repository has hit twice already: a column whose
values come from outside and are never constrained. `transactions.type` got its `CHECK` in
`0002` only after someone asked what was actually stored; `asset_type` still has none, and
the blocker is the same inventory question — `SELECT DISTINCT asset_type FROM assets` across
real databases, because a `CHECK` written from the enum in the bundle schema rather than from
live data refuses rows on migration and takes the app down at boot. The rule that falls out
of both: **inventory live values before writing a constraint**, and prefer refusing at the
write boundary to rewriting what is stored.

## Why it is not in this change

The classification fix stands alone, is already carrying a live user's tax report, and should
be merged without waiting on a schema decision. Steps 2 and 3 are a migration plus an import
UI change and deserve their own spec, their own audit of live data, and their own review.
