# Review — `docs/superpowers/specs/2026-12-03-price-table-split-design.md`

**Single-reviewer pass, 2026-12-06.** Target: full file, lines 1–362, read against the code that
now exists (`0008_price_tables.sql`, `0009_drop_historical_prices.sql`, the price layer, the
bundle, the gates). Repo root: `/home/coder/wt-pp-o10-spec`, branch `feat/import-identity-resolution-spec`
at `dfcb2d6`.

This is **not** a goldfish round. The two sibling records at this root were five reviewers over five
rounds; this is one reviewer who could check every claim against shipped code rather than against
intention, which is the thing those two drafts could not do. It is filed here because the spec's own
header names this pass as outstanding and points at the repo root as where a reader looks.

**Verdict: the design held. The document has one decision whose stated reason argues against what
shipped, one migration refusal nobody sanctioned, and one word — "differ" — that means something the
spec never says it means.**

Everything load-bearing checked out. The schema is what §4 says it is; `foreign_keys_test.rs` does
assert eight FKs and two cascades exactly as §4 predicted; `check_migrations.sh` has zero mentions of
`historical_prices` and eighteen of the new tables, as §8 required; the five §8 test properties all
exist, and the backfill suite is richer than the four cases §8 asked for (twelve tests, including
case-variant disagreements and one asset's label being another asset's provider symbol); §7's
behaviour change is real and tested (`a_bundle_price_for_a_symbol_the_portfolio_does_not_hold_writes_nothing`);
`allow_price_restore`'s comment was rewritten rather than kept, as §7 demanded.

---

## Verification of the claims I did not take on assertion

| Claim | Verdict |
| --- | --- |
| D2: "`0008` creates both tables, backfills, guards, and **drops `historical_prices`** — in one migration" | **contradicted** — the drop is `0009_drop_historical_prices.sql` |
| §5: "Order inside `0008`: create → backfill FX → backfill asset closes → guard → **drop**" | **contradicted** — `0008` ends at the guards |
| §9: "One migration, one deploy" | **half true** — two migrations, one deploy |
| §4: `asset_prices` is the second cascading FK; `foreign_keys_test` becomes eight and two | **confirmed** — `foreign_keys_test.rs:108` |
| §8: `check_migrations.sh` loses the `historical_prices` block, gains both tables | **confirmed** — 0 vs 18 mentions |
| §5 guard 1: "an FX-shaped row with no `fx_rates` counterpart" | **understated** — `0008:166-172` matches the *value* too, and its comment explains that the key alone is satisfied by the other spelling's row |
| §5: orphans are "counted and printed" | **true of the audit script, not the migration** — `0008` contains no `RAISE NOTICE` and no orphan count; `audit_price_keys.sh:33-36` is where the number is printed |
| §5: the FX predicate "is the same one `currency_service` already uses" | **not literally true** — the migration has SQL `upper(symbol) ~ '^[A-Z]{6}=X$'`; `currency_service` has `pair_from_symbol` (`:55-64`, suffix strip plus length checks). They agree today; they are two implementations |
| §7: `restore.rs:281` / `:339` / `:409` | **stale** — the `DELETE FROM assets` is `:324`, the asset insert `:382`, the price insert `:461`. The ordering fact they support is correct |
| §6: "three in `analytics.rs` (including `resolve_close`, which gains `asset_id`)" | **confirmed** — `src/api_routes/analytics.rs`, 3 call sites, `resolve_close` takes `asset_id` at `:911` |
| §6: "five in `stats_engine.rs`" | **four**, not five |
| §8: the two-spelling retirement test exists | **exists, differently named** — `price_uniqueness_test.rs` (PK rejects a second close; the upsert replaces) and `backup_test.rs:2493`. The property is now structural: `asset_prices` has no symbol column to spell two ways |
| §8: restore fan-out and restore narrowing tests exist | **confirmed** — `backup_test.rs:2402` and `:2456` |
| §8: `isolation_test.rs` gains an `asset_prices` case | **confirmed** — `:471` |
| §7: `ON CONFLICT (symbol, date)` becomes `(asset_id, date)` | **confirmed** — `restore.rs:461` |
| §12: O10 "still open in the identity spec's register" | **stale** — slice 2 answered O10 in this same PR |
| §8: `check_sqlx_cache.sh` residue "if pinned, needs the new number" | **it is printed, not pinned** — `check_sqlx_cache.sh:107-109` echoes the count and does not compare it |

---

## Category B — CONTEST: decisions only you can make

### CF-B1 — D2's stated reason for "one migration" is the reason two migrations are safe

D2 rejects expand-then-contract and mandates one file "because `sqlx::migrate!` runs at startup and a
partial state cannot be resumed". But `sqlx::migrate!` runs the whole directory in one startup, so
two files are *also* one step at deploy time — which is precisely what `0009`'s own header says:
"Both files still run in the same startup, so the deployment sees one irreversible step — which is
what its rollback assumes."

The plan was written with two migrations from the beginning ("Schema first without the drop … then
the drop"), and its reason is the one that actually mattered: **every commit stays green**. A single
file would have forced the schema change and every call site into one commit, which is the opposite
of how this branch works.

So the shipped design is better than the decision that authorised it, and the decision's argument is
wrong on its face. This is the decision carrying the only `DROP TABLE` in the body of work, so its
text should not rest on a false premise.

**Fix:** rewrite D2 to record what was decided and why (two files, one startup, one irreversible
step, per-commit greenness as the reason), then correct §5's order line and §9's "One migration".

### CF-B2 — "differ" is textual, and a formatting difference stops a deploy

D3 and §5 say the migration `RAISE`s when two spellings "differ". The implementation is
`count(DISTINCT close_price) > 1` on a `TEXT` column (`0008:105`, and the audit does the same at
`audit_price_keys.sh:107-111`). So `100` and `100.0` **are** a disagreement, and the migration
refuses.

That is not obviously wrong — `close_price TEXT` is lossy and the spec refuses to guess (§4 says so) —
but it is a fact an operator needs before deploy day, and the spec does not state it anywhere,
including in §10's risk that a disagreement can block a deploy. Multiple writers exist for these
values (the pricing layer writes a `Decimal`'s `to_string()`; a bundle carries whatever text the
export produced), so `100` beside `100.0` is a realistic row pair, not a hypothetical.

**Decide:** is textual identity the rule? If yes, say it in D3, in §5's table and in §10, and make
the audit's output say it too, so a printed conflict reads as "these strings differ" rather than
"these prices disagree". If no, compare numerically in both the migration and the audit — one rule,
two places.

### CF-B3 — the FX half has a refusal the spec never sanctioned

`0008:60` raises `'fx pair %/% on %: % distinct closes: %'`. Nothing in D3 or §5 authorises an FX
refusal: D3's disagreement rule is written entirely about assets, and §5's FX paragraph reads as
though FX cannot refuse ("one that matches nothing is not an error", "copied anyway"). The behaviour
is tested and deliberate (`case_variants_of_one_pair_that_disagree_refuse_the_migration`), and it is
the same logic as D3 applied to a pair whose two case-variant spellings carry different closes — but
a reader of §5 alone would not know a pair can stop the migration.

**Decide:** sanction it (one sentence in D3, one row in §5's FX paragraph) or remove it. Keeping it
is the better answer; the spec just has to say so.

---

## Category A — PROPOSE FIX: text defects, no decision required

- **A1 — §12** lists O10 as still open. Slice 2 answered it on this branch. Point at the slice 2 spec.
- **A2 — §7's line citations** drifted: `restore.rs` 281/339/409 → 324/382/461. The ordering fact is
  correct; the numbers are not. Either update them or cite them by name (`the replace-mode DELETE`,
  `the asset insert`, `the price insert`) so they stop rotting.
- **A3 — §5's orphan count** is printed by `audit_price_keys.sh`, not by the migration. One clause
  fixes the ambiguity, and it matters because the migration is what runs unattended.
- **A4 — §5's "the same predicate"** overstates: two implementations, agreeing today. Name both, and
  name the test that would notice if they drift.
- **A5 — §8's G2 test** exists under different names. Name them, and record that the property is now
  structural — there is no symbol column to spell two ways — which is a stronger guarantee than the
  test the spec asked for.
- **A6 — §8's `check_sqlx_cache` question** has an answer now: the residue is printed, not pinned.
  Write the answer down; a conditional in a shipped spec is a question left hanging.
- **A7 — §6's call-site counts**: `analytics.rs` is `src/api_routes/analytics.rs`, and
  `stats_engine.rs` has four call sites, not five.
- **A8 — the Status block** should stop saying "spec still awaiting review" once this record is
  accepted, and should say where the drop lives. Right now a reader learns about `0009` from the
  status line and from nothing in §3, §5 or §9.

---

## What this spec did well

Worth saying, because it is why the pass came back clean on substance:

- **§5's guard is honest about being a guard.** The comment on the unlanded-close guard says it
  "cannot currently fire" and keeps it anyway, with the reason. Most specs assert their guards work.
- **§7 named its own behaviour change before anyone found it** — a bundle price for a symbol no
  restored asset holds is now dropped rather than stored as an orphan — and called it "a narrowing
  worth naming rather than discovering". It is tested (`backup_test.rs:2456`).
- **§6 insisted the test's intent survive the test's refactor**, naming `pricing_outage_test`'s
  missing-ticker case and what would be lost by "fixing" it. That is the difference between a plan
  and a warning.
- **§4 predicted its own gate fallout** — the FK count, the cascade count, the migration gate's
  column block — and every prediction held.
- **D4 says what the isolation improvement does not cover** instead of implying the whole table became
  safe, and §10 repeats it.

---

## Open questions for the owner

1. CF-B2 — is textual identity the rule for "differ"?
2. CF-B3 — sanction the FX refusal?
3. Do you want a goldfish round on this spec for parity with the two siblings, given this pass
   already checked every claim against shipped code?

---

## Resolution — ruled and applied 2026-12-06

**CF-B2 was ruled against text identity: a decimal difference is what stops the migration, not a
formatting difference.** That made it a code change, not a documentation one, and it is the only
finding that became one:

- `0008` now compares each group as a number. `pg_input_is_valid(close_price, 'numeric')` guards the
  cast, and a close that will not parse falls the group back to textual comparison — an unparseable
  value cannot be shown to equal anything, and a migration that guesses when it cannot compare is
  the one this file exists to refuse.
- The text that survives a numeric agreement is now **the provider spelling's**, not `min()`'s
  lexicographic pick. That is D3's rule applied to the residue of the choice, and it means a
  backfilled row is indistinguishable from a fetched one. The FX half has no provider spelling to
  prefer, so it keeps `min` and says so.
- The post-backfill FX guard compares numerically too. Left as text, `100` in `historical_prices`
  against a stored `100.0` would have been called stranded and raised — the same rule had to reach
  every place the old text equality lived.
- `audit_price_keys.sh` carries the identical rule, in both its queries, so the audit and the
  migration still cannot disagree about what a conflict is.
- Four tests: a formatting difference is not a disagreement and the provider text survives; the same
  on the FX half including the guard; an unparseable close beside a number still refuses; two
  identical unparseable closes do not. `price_backfill_test` is 15 green, and the audit was run
  against a scratch database at `0007` to confirm it prints `ok` for `100`/`100.0` and `FOUND` for
  `100`/`120` — a separate implementation needs its own evidence.

**CF-B1 and CF-B3 were accepted as documentation defects and fixed in the spec**: D2 now records two
files with the reason that actually decided it (per-commit greenness) and says plainly that its own
first argument was wrong; §5's order line and §9's deploy line stopped claiming the drop is in
`0008`; and the FX refusal is sanctioned in §5 with the test that pins it named.

**All eight Category A items are applied**, including the two that were quietly the most useful:
§7 now cites the restore ordering by name instead of by line number, and §8 records that the G2
property is structural rather than a test property — `asset_prices` has no symbol column to spell
two ways, which is a stronger guarantee than the one the section asked for.

**Still open:** question 3, the goldfish round. This pass checked every claim against shipped code,
which is a different and narrower thing than five independent reviewers arguing about whether the
split was the right call.
