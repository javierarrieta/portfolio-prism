# An external fill id on `transactions`

Status: **proposed, not started.** Recorded 2026-11-28, from the review of PR #85 (the
count-based dedup in `agent/staging.rs`).

## The rule that cannot be fixed with a better map

`staging::apply` decides whether a staged row is already stored by matching five fields —
`(date, type, quantity, price, fee)` — against the rows held for that asset, and it matches
them **by count**: `M` stored rows cover `N` staged rows down to `max(0, N - M)`.

Counting fixed #83, where one order split into several identical fills could never finish
importing. It cannot become an identity test, because the five fields are not an identity.
Two separate orders, both split on one day at one price, with per-fill fees that round to the
same amount, produce rows that are equal in every field the key holds. So:

- 3 fills stored, a second statement carries 5 with the same key → 2 land, and the response
  says `skipped_duplicates: 3`. Those 3 were not already there. The import is short by 3 rows
  and reports the shortfall as a duplicate.

This is reported, not silent, and it is strictly better than the set membership it replaced
(which dropped all 5, forever, in every later batch). It is the ceiling of content matching.

## What would clear it

A broker's own identifier for the fill, stored on the row and matched instead of the money
fields when it is present:

- a nullable `external_ref` on `transactions`, with a unique partial index on
  `(asset_id, external_ref) WHERE external_ref IS NOT NULL`, added by a migration that first
  audits live data the way `0006` did — `sqlx::migrate!` runs at startup, so a migration that
  raises is a crashloop;
- an optional field on `ProposalTx`. `ProposalTx` is `deny_unknown_fields`, so an agent
  sending the field today is refused; adding it as `Option` with a default keeps every payload
  that does not send it valid, which is the ordering that lets the wire change land before
  any client depends on it;
- dedup keyed on `external_ref` when present, falling back to the counted five-field rule
  when it is not, so the browser importer and every existing bundle are untouched.

## Why it is not in this PR

#83 is a row that could not be imported. This is a different row — one that can be imported
and is not, because nothing in the statement distinguishes it from a repeat. Fixing the first
did not require deciding what identity means, and deciding that is a schema and protocol
change with a data audit in front of it, not a change to a `HashMap`.
