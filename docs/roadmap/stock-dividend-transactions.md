# Stock dividends have no transaction type

Status: **not started.** Recorded 2026-11-15 while the reason is fresh; revised 2026-12-10, because
the integrity half of it has shipped since (see "The trap this document was written to prevent").

## Why this exists as a document

A real database import surfaced a batch of `BUY` rows with `price = 0.0`. They are not missing
data and they are not junk: they are **shares received as a stock dividend**, acquired for no cash.
An automated review of that import flagged them as incomplete records. They are the correct value,
and the application has no other way to express it.

`KNOWN_TRANSACTION_TYPES` is `["BUY", "SELL", "SPLIT"]` (`backend_rust/src/backup/mod.rs`).
There is no type for shares received for free.

## What the zero-cost encoding does to the numbers

A zero-cost lot is not a bug; it is the arithmetic the encoding implies.

- The `latent_roi` computation in `tax_engine` sets the ratio to `0` when `lot_cost` is zero,
  because there is nothing to divide by.
- `latent_gain_loss` for such a lot is the **full market value**, and selling it books **full
  proceeds** as realized gain.

Whether zero is the basis you want to carry is the open question below, not a defect.

## The trap this document was written to prevent

**Closed.** Kept because it is the reason this is a design question rather than a patch.

At `v0.1.0-M1` the ordinary write path did not restrict `transaction.type` to the known set —
only `SPLIT` was special-cased — while the backup boundary did. The two ends of the product
disagreed, one way: you could write it, you could not read it back. Proven then against a local M1
on Postgres 18.7, using a throwaway database and a synthetic type name:

```norun
POST /api/portfolios/1/assets/1/transactions  {"type":"DIVIDEND","quantity":"10","price":"0",…}
  → 200   {"id":39,"type":"DIVIDEND",…}
GET  /api/backup/export?portfolio_ids=1
  → 200   the exported bundle carries "type": "DIVIDEND"
POST /api/backup/preview?mode=copy   (that bundle)
  → 422   {"path":"portfolios[0].assets[0].transactions[N].type",
           "reason":"\"DIVIDEND\" is not one of [\"BUY\", \"SELL\", \"SPLIT\"]"}
```

The same request is now refused before it reaches the database. `models::TxType` is the wire
authority — `#[serde(rename_all = "UPPERCASE")]`, so a `TransactionCreate` outside the three
fails at deserialisation and never reaches `services::transactions::insert`. The storage side is
closed separately by the `CHECK` in `0002_transaction_type_check.sql`, so a writer that bypasses
the enum still cannot store a fourth spelling. `tests/tx_type_test.rs` pins all of it: the three
accepted spellings, the refusal of a lowercase one rather than its normalisation, and
`backup::KNOWN_TRANSACTION_TYPES` agreeing with both.

So what remains is the feature, not the hole. Inventing a type is no longer possible, which is why
it has to be added deliberately — and why the expensive part below is the whole cost.

## Why `SPLIT` is not the answer

A split re-rates shares already held; a stock dividend issues new shares. `SPLIT` also requires a
positive quantity **and** a positive price, is limited to one per asset per UTC calendar day
(`uq_split_asset_date`), and has its fee zeroed by the write path. None of that describes a free
share.

## The decision the product has to make, and this doc will not make

Whether a share received for free carries zero basis or an assigned non-zero basis is a tax
question for the owner, in their jurisdiction, with their adviser — not a developer's choice. In
several jurisdictions a stock dividend is treated as a cash dividend that was then reinvested,
which gives the new shares a non-zero acquisition value rather than zero. The application currently
cannot record anything but zero.

Whatever is chosen has to be **recorded as data at the time**, not inferred later from a zero price
— because "free because it was a dividend" and "free because nobody filled the field in" are
indistinguishable in the current schema, and only one of them is correct.

## What a fix touches

- A new member of `models::TxType` **and** `backup::KNOWN_TRANSACTION_TYPES`, and a migration that
  extends the `CHECK` — the three places `tests/tx_type_test.rs` already holds together. The
  write-path validation that used to be missing shipped on its own; this feature no longer has to
  carry it.
- The tax engine's cost-basis handling for the new type.
- **Backup schema `v3`.** `v2` shipped with the asset-identity work, and `v1` is still accepted
  (`v1.json` is no longer generated, but a bundle that declares it still restores). Adding an enum
  member is exactly the case `docs/backup-schema/README.md` covers: a bundle valid under `v2` must
  keep validating, so this needs a `v3.json` artifact and a `v2 -> v3` upgrader in
  `backup::upgrade_to_current`, with `ACCEPTED_VERSIONS` only ever growing. This is the expensive
  part, and the main reason to write the change down before someone "just adds" a type to the
  array.
- Frontend: the transaction form, the statement and the tax report display.
- Existing data. Rows already recorded as `BUY` at `0` would have to be decided on: whether they
  become the new type *is* the tax question above, so it cannot be answered inside a migration file.

## Do not do this

Do not "clean up" zero-price `BUY` rows as junk. Where they came from real events, they are the
correct and only available representation of those events.
