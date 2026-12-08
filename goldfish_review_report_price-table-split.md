# Goldfish review — `docs/superpowers/specs/2026-12-03-price-table-split-design.md`

**Round 1 of 5.** Target: full file, lines 1–403. Repo root: `/home/coder/wt-pp-o10-spec`, code at `5f60a5f`.

| Reviewer | Standard | Status | Blocker | Major | Nit |
| --- | --- | --- | --- | --- | --- |
| `design_critic` | feature-spec | completed | 2 | 5 | 1 |
| `codebase_details` | feature-spec | completed | 0 | 5 | 4 |
| `structural` | feature-spec | completed | 0 | 6 | 4 |
| `implementation_readiness` | impl-readiness | completed | 0 | 6 | 4 |
| `zoom_out` | zoom-out | completed | 0 | 3 | 3 |

No reviewer failed or was recorded *not run*. **Round 1 is not clean.**

The counts are as each reviewer reported them. After deduplication the round produced
**30 distinct findings**: 1 code defect, 18 text defects, 6 design gaps, 5 parkable, and
**1 false positive**. Two reviewers timed out at 30 minutes on the first attempt and were
re-run with a timebox; nothing was dropped from the reviewer set.

## Elephant verdict

**The design held. My CF-B2 fix did not.**

The round's most valuable finding is a code defect in commit `5f60a5f`, the commit that
made "differ" mean a different *number*. It fixed `0008` (both halves) and the audit's
**asset** half, and its message claimed "the audit script's two queries carry the identical
rule". The audit's **pair** half still compared text. Two reviewers caught it independently;
I measured it before believing either.

That is the second time this week a reviewer's claim about my own work turned out to be the
one that was right, and it is the reason the claims were measured rather than adjudicated.

Beyond that single defect, the convergence is on three things:

- **The spec now asserts more than the code delivers.** Four reviewers, separately, found
  prose that overstates a guarantee: §5 calls the guards external verification when `0008`'s
  own comment says one "cannot currently fire"; §8 says the residue count "is not pinned"
  when `tests/sqlx_cache_test.rs::REAL_RESIDUE` pins it; §12 calls the `asset_id` key "what
  makes renaming safe" after the split made renaming *silently retain* the wrong history.
  Each is a sentence that will be believed and found false later.
- **The FX half was never argued, only asserted.** `zoom_out` and `design_critic` both landed
  on D1's rejection reading as a naming preference ("the name is the interface") while the FX
  half cost roughly half the migration, a second backfill, a second conflict rule, a second
  guard, a duplicated pair-regex, and a refusal path the spec did not sanction until the
  single-reviewer pass found it.
- **House shape drifted.** `§3` has zero `Implements:` pointers where both siblings have
  seven; `§8` cites line numbers in a file it already changed, in future tense, in a spec
  whose status header says the work landed.

### Verification of the contested claims

Every finding below was checked in the tree at `5f60a5f` before being accepted.

| Claim | Verdict |
| --- | --- |
| The audit's pair half compares text, so it alarms on `100` vs `100.0` | **confirmed, and it is a bug** — scratch DB at `0007`, `EURUSD=X 100` + `eurusd=x 100.0` printed `FOUND … '100', '100.0'` and `AUDIT COMPLETE — 0008 will REFUSE to apply`, while `0008`'s FX `HAVING` (`0008:70-74`) compares numerically and applies cleanly. **Fixed in `1ce8276`**, re-measured on four cases. |
| `check_sqlx_cache.sh`'s residue count **is** pinned, so §8's "there was no figure to update" is false | **confirmed** — `tests/sqlx_cache_test.rs:63` `const REAL_RESIDUE: usize = 10`, asserted at `:392`. The count did not move; the *reason* given in §8 is wrong. |
| The claim set is not "one provider symbol" — one asset can hold several | **confirmed** — `0007_asset_identity.sql` keys on `(asset_id, provider)`, `0008`'s `claimed` CTE unions every row, and the survivor is `array_agg(… ORDER BY from_identity DESC, spelling)`, i.e. **alphabetically first among provider symbols**, which contradicts D3's "what every new write uses". |
| A row can land in **both** new tables and §5 never says so | **confirmed** — `tests/price_backfill_test.rs:652` `an_asset_labelled_like_a_pair_lands_in_both_tables`. |
| Guard 1 is described as key-only but matches on value too | **confirmed** — `0008:180-197`, and its comment says a key-only existence check can never fire. |
| Both guards are post-conditions of the inserts they check | **confirmed** — `0008:160-163` says so in the first person. §5's "verifiable on a population this spec's author cannot see" sells a self-check as external verification. |
| §8's `check_migrations.sh:383-389` / `:487` are dead coordinates | **confirmed** — `:383-389` is now the `assets` block, `:487` is an unrelated comment; the new blocks are `# --- asset_prices ---` at `413-426`. §7 de-cites line numbers for exactly this reason. |
| §5's stated order (backfill → guards) is not the shipped order | **confirmed** — each half's disagreement `RAISE` runs *before* its insert (`0008:56-88`, `100-141`); that ordering is what makes the `array_agg` pick safe. |
| The plan's `want asset_prices asset_id int8` cannot pass | **confirmed** — `information_schema` reports `bigint`; the shipped script says `bigint` (`check_migrations.sh:418`). A third plan step that did not land as written, and unlike the two in the status block, it is unrecorded. |
| `pg_input_is_valid` puts an unstated version floor on the spec | **confirmed** — it is Postgres 16+; the spec never names a version. The safe-cast predicate that avoids aborting the transaction on unparseable rows is stated nowhere. |
| The backfill splices two spellings' **date ranges** with no same-instrument test | **confirmed** — `claimed` joins on spelling and groups by `(asset, date)`, so two spellings with **disjoint** dates merge silently and nothing refuses. The numeric rule only sees dates where both overlap. |
| Orphans are destroyed with no record | **confirmed** — `0008` has four `RAISE EXCEPTION` and **no `RAISE NOTICE`**; `audit_price_keys.sh` needs `historical_prices` to exist, so the count is unknowable after `0009`. |
| §9's rollback needs two opt-in flags the reader is never told about | **confirmed** — `include_prices` absent means omit (`api_routes/backup.rs:235`); `BACKUP_ALLOW_PRICE_RESTORE` defaults off (`backup/mod.rs:117`). A priceless bundle restores cleanly and returns empty charts. Flagged independently by two reviewers. |
| Replace-mode restore deletes every cached close the caller owns; §7 names only one behaviour change | **confirmed** — `ON DELETE CASCADE` plus `export` omitting `prices[]` by default. The code warns (`restore.rs:104-111`); the spec does not. |
| §1.3 says a rename "detaches" history; post-split it **retains** it under the wrong instrument | **confirmed** — the text predates the split's effect and now describes the opposite failure. |
| `pre_cutover_audit.sh:176` will hard-fail after `0009` | **false positive** — that script runs against the **SQLite** file by design; its header says so in a paragraph titled "Why SQLite and not Postgres". `historical_prices` still exists there. Rejected. |

## Category A — text defects (mechanical, no ruling needed)

1. §8's residue claim: name `tests/sqlx_cache_test.rs::REAL_RESIDUE` and record that the split left it at 10.
2. §8's dead line numbers → cite the named blocks; put §8 in past tense like §7.
3. §5's order → disagreement check precedes each insert; asset-unlanded guard precedes FX-stranded.
4. Guard 1 → "no `fx_rates` row **carrying that value**", and note the guard order.
5. §5's "verifiable on a population …" → the guards are startup/CI assertions; say what they detect (a bug in the SQL) and give them a removal trigger.
6. Claim set → `{upper(a.symbol)} ∪ {every provider_symbol row}`, and state the alphabetical tie-break among provider spellings.
7. §5 → one sentence naming the FX/asset overlap and the test that pins it.
8. §5 → the safe-cast predicate (`pg_input_is_valid` in a `CASE`) and the Postgres 16 floor.
9. §5 → one paragraph naming every place the numeric rule now lives (two migration queries, two guards, two audit queries) and what would notice if they diverge. The pair regex already has this sentence; the numeric rule is longer and load-bearing and has none.
10. §1.3 item 3 → a rename now **retains** the old closes under the wrong instrument; §12's "what makes it safe" must become a precondition.
11. §7 → add the second behaviour change: replace-mode restore deletes every cached close you own.
12. §9 → name both flags, and define "verify it opens" as "restore into scratch **with the flag on** and see the closes".
13. §10 → same two flags in the first risk.
14. §7 → state the case-fold and which spelling survives export dedupe.
15. §8 "Backfill, four cases" → 15 ship; enumerate, or state "one case per row of §5's table, per half".
16. §6 → mark receivers and visibility (`&self` methods, `prices_from_db` is `pub(crate)`); fix the call-site counts (three in `stats_engine`, four in `analytics.rs` plus `resolve_close`).
17. §3 → add the house preamble and one `Implements:` line per decision (siblings: 7 each; this file: 0).
18. D2 → retitle the rejection "*across two deploys*"; as written it reads as rejecting what shipped.
19. D3 → add the FX-pair refusal; §3 is where a reader audits "what can refuse this migration".
20. D4 → promote the inline rejection to the italic house shape, and drop the duplication clause (it hands a reader a quoted reason to "fix" the asset-side duplication §10 deliberately accepted; the real distinction is that a pair has no owner).
21. Cross-references → "identity spec §10.2" does not exist; the over-refusal is closed-position §11.2. Also `(§D4)` → `(D4)`, and `(§7, G2)` → §8.
22. §2 vs §12 → four of six items duplicate near-verbatim and have already drifted.
23. §9 → rename "Deployment and rollback", add a post-deploy confirmation step, and state the rollback policy once rather than three times.
24. Plan status block → record the third step that did not land (`int8` → `bigint`).
25. `check_access_gate.sh` "inspects `src/api_routes` only" → Rule D also reads `src/agent/tools.rs`.
26. Pair-regex agreement domain → `pair_from_symbol` accepts any 6 characters (`GB1USD=X` parses in Rust, not in SQL); state the domain or tighten the parser.

## Category B — design gaps (need a ruling)

**B1. The same-instrument assumption.** The backfill merges two spellings' date ranges into
one `(asset_id, date)` series. The numeric rule only compares dates where **both** spellings
have a row; two spellings with disjoint dates splice silently, and `0009` makes it
unrecoverable. G2 asserts "one instrument has one history" — which is the thing slice 1b's
resolver is permitted to get wrong. The clean fix (store the fetched spelling, or the
identity row id, on the price row) is a **migration**, which this slice forbids. Options:
extend `audit_price_keys.sh` to report per-asset date ranges covered by only one spelling
and treat zero overlap as a red flag; or record it in §10 as an accepted, named risk.

**B2. Silent orphans.** `0008` neither counts nor reports the rows `0009` will destroy, and
the only script that can count them cannot run afterwards. A `RAISE NOTICE` is
unattended-safe and contradicts nothing in §5's "stays silent" rationale, which is about
*refusing*.

**B3. Tenant model.** §1.1 frames the problem as one tenant writing market data another
reads; §10 justifies the nuke-rollback as "one person's book". A reader can falsify either
half from the other. The spec must state the deployment assumption once, with the evidence,
and have D2 and §1 cite it.

**B4. FX was never argued.** D1's rejection prices the FX half as free. Rewrite it to say
what it bought (canonical pair key, no misnamed table) and what it cost, so the judgement
can be repeated rather than quoted.

**B5. Rename safety.** §12 says the `asset_id` key makes a future rename safe. Post-split it
does the opposite: the history no longer detaches visibly, it silently changes meaning.
§12 should read as a precondition — no route may write `symbol` until closes carry provenance.

**B6. No test runs the audit script.** The migration has 15 cases; the audit has none, which
is how the halves drifted in the commit meant to align them. A parity test needs `psql` on
PATH, which `cargo test` does not currently require — so it either skips silently (weak) or
hard-fails without `psql` (breaks local runs). A scope decision, not a mechanical one.

> **Closed after the round, by deletion rather than by a test.** The operator's answer was that the
> duplication itself was the problem. The audit now dumps the database, restores it into
> `prism_audit_dryrun_<pid>`, and runs `sqlx migrate run --target-version 0008` on the copy, so the
> verdict *is* the migration's exit status and its own `RAISE` text. One implementation of the
> agreement rule is left — the one that runs on deploy day — and a parity test between two files has
> nothing left to check. The cost this trades away (one conflict named per run, where the old audit
> listed ten) is recorded in the spec's §10. See §5 of the spec.

## Category C — parkable

- §10's duplication concession vs D4's wording (overlaps B4).
- FK/cascade count stated in both §4 and §8.
- Rate-limit fairness and other minors carried from the code review.
- `§8`'s future tense (folded into A2).
- The `seed_price` churn inventory living in §6 rather than §8 (house shape, no correctness impact).

## Decisions requested

1. **B3** — single-tenant or multi-tenant? Gates how §1, D2, §9 and §10 must read.
   **Answered:** one user today, shared portfolios is the goal. §1 now separates the security
   posture from the operational one and gates the nuke-rollback on one owner, with the falsifier
   written down; the sharing work is issue #103.
2. **B1** — extend the audit, or record the splice as a named risk? (The clean fix is a migration
   and is out of scope.) **Recorded as an accepted risk** in §10.
3. **B6** — add an audit parity test, accepting the `psql` dependency tradeoff? **Closed by
   deletion** — the audit runs the migration on a copy, so there is no second implementation left
   to keep in step.
