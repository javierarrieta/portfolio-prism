# Goldfish review — `docs/superpowers/specs/2026-12-01-closed-position-pricing-design.md`

**Round 1 of 5.** Target: full file, lines 1–203. Repo root: `/home/coder/wt-pp-pricing-identity`, code at `a4af2e1`.

| Reviewer | Standard | Status | Blocker | Major | Nit |
| --- | --- | --- | --- | --- | --- |
| `design_critic` | feature-spec | completed | 2 | 5 | 3 |
| `codebase_details` | feature-spec | completed | 2 | 6 | 3 |
| `structural` | feature-spec | completed | 0 | 6 | 5 |
| `implementation_readiness` | impl-readiness | completed | 3 | 5 | 4 |
| `zoom_out` | zoom-out | completed | 1 | 3 | 2 |

No reviewer failed or was recorded *not run*. **Round 1 is not clean.**

## Elephant verdict

**The spec is not implementable as written, and the damage is in one place: §4's predicate.**
Four of five reviewers independently concluded that a scalar quantity model is the wrong
mechanism, and the fifth proposed the alternative that deletes it. The diagnosis (§1–§3) is
sound and every reviewer kept it; §4.2, §6 and §7 cannot be executed.

The convergence is the finding. Four different personas, four different routes, one
destination:

- **design_critic** — the unclamped total carries a permanent negative offset that cancels a
  later purchase; the alternative that removes the risk entirely was never examined.
- **codebase_details** — same counterexample, plus a second one; and `stats_engine.rs:255`
  already implements the floor I chose not to use.
- **implementation_readiness** — the predicate fails §7's own mandated equivalence test on a
  fixture that already exists in the repo.
- **zoom_out** — the answer already exists at the call site one statement later; this would be
  the **third** independent "how much is open" model in the codebase.

I verified every contested claim in the code rather than adjudicate on assertion. All held.

### Verification of the contested claims

| Claim | Verdict |
| --- | --- |
| `test_sell_breakdown_before_any_buy_is_all_unmatched` (`tax_engine.rs:327-338`) is a sell-before-buy-then-reopen fixture | **confirmed** — `SELL 50 @2024-12-01`, `BUY 50 @2025-01-01`. Engine holds a 50-unit open lot; my total returns 0. §7's own test fails on landing. |
| `stats_engine.rs:255` floors at zero: `*entry = (*entry - tx_qty).max(Decimal::ZERO)` | **confirmed** — the house rule is the clamp I deliberately omitted. |
| `stats_engine.rs:216-262` is already a scalar running total with split ratios and a verbatim copy of the split-priority sort (`:220-225` vs `tax_engine.rs:625-631`) | **confirmed** — my predicate would be the third model, with a *different* floor convention from the second. |
| `services/transactions.rs:37-41` validates positivity only for `SPLIT`; `TransactionCreate.quantity` has no constraint | **confirmed** — a negative BUY quantity is storable. |
| The FX pair prefetch is at `analytics.rs:959-978`, **before** `resolve_close` (`:985`) | **confirmed** — change (b) as placed cannot fix the FX leg. |
| `replay()` calls `get_rate` at every transaction date and propagates with `?` (`tax_engine.rs:651-657`) | **confirmed** — "no rate available" fails inside `replay()`, which change (a) cannot reach. |
| `calculate_lots` converts the price at `Utc::now()`'s rate (`:809-824`) **before** `replay()` (`:826`), with no empty-input early return | **confirmed** — the undated path can 500 (`analytics.rs:205-209`), so §1's "softer symptom" is untrue of the rate leg. |
| The quoted doc comment *"Takes no current price — realized P&L needs none"* belongs to `sell_breakdown` (`:1004-1007`), not `replay` (`:635-638`) | **confirmed** — substance holds (replay takes no price parameter), attribution does not. Also inherited into the identity spec §15. |
| The `AssetTotals` doc comment is emitted into `docs/openapi/openapi.json:1635` and `frontend/src/types/api.d.ts:250` | **confirmed by grep** — §5's "untouched" claim is false. |
| `a_window_end_on_a_non_trading_day_reports_the_close_it_used` (`tests/tax_report_test.rs:459-485`) asserts `price_date_used` for every total and every row, and its `SOLDIT` is flat at the window end | **confirmed** — change (b) breaks it. The fixture also **over-sells by 10** (buys 60+40, sells 100+10, comment at `:247`): the Blocker-1 shape is already in the shared test data. |
| `ReportRow::sold_lot` / `unmatched` pass `Some(price_date_used)` / `Some(price_source)` (`analytics.rs:1045-1053`) | **confirmed** — a third edit is forced, and it reaches the CSV (`report_csv.rs:107-112`). |
| `AssetTotals::empty` zeroes `realized_in_window` / `realized_cumulative` (`schemas.rs:657-658`) | **confirmed** — §5's "already builds that row" overstates the reuse; the flat case needs realized figures filled in. |
| `sorted_transactions` is a **private** associated fn of `TaxLotEngine` (`:622-633`) | **confirmed** — free fn vs associated fn changes call syntax at three sites and whether the predicate may call the sorter. |
| `sorted_transactions` tie-breaks on an exact `DateTime<Utc>` equality, not a calendar day | **confirmed** — the code comment at `:622` says "same-day" and is itself imprecise; I inherited it. |

## Category A — PROPOSE FIX: defects repairable without a design decision

| # | Finding | Reviewer | Fix |
| --- | --- | --- | --- |
| A1 | §1 misattributes the doc comment to `replay()` | codebase_details | Cite `replay()`'s signature (no price parameter) instead of `sell_breakdown`'s comment. Fix the same error in the identity spec §15. |
| A2 | §5's "openapi.json and api.d.ts are untouched" is false | codebase_details, impl_readiness | State that widening the doc comment regenerates both artifacts (`--print-openapi`, `npm run generate-types`), or leave the comment alone and say so. |
| A3 | §5's frontend evidence does not exist | codebase_details | `ReportAssetTotals` is in `types.ts:185-200`, used by no component; `!in_scope` assets emit no rows. Cite `ReportControls.tsx:218` for the row cell and name `report_csv.rs:107-112` as the second consumer. |
| A4 | §5's "AssetTotals::empty already builds that row" overstates reuse | zoom_out | `empty` zeroes realized; the flat case needs a second constructor or post-hoc assignment. |
| A5 | §6 says "Two" and lists three; §9 says "One reviewable change" and lists four | structural, zoom_out | Fix both counts. |
| A6 | §5 mandates a `schemas.rs` edit that §6 and §9 do not own | structural | Move it into the change list and the landing order. |
| A7 | Change (c) has no verification item in §7 | structural | Add one, or drop (c) (see B4). |
| A8 | Line 13 declares a *measured* convention the body never uses | structural | Mark the claims or delete the sentence. |
| A9 | No Goals section; no Problem Statement; no Decisions/Alternatives anchor | structural, design_critic, codebase_details | Add Goals beside §3, and a numbered Decisions section in the sibling spec's `D`-numbered form with `*Rejected:*` lines — not a bolted-on "Alternatives Considered". |
| A10 | Citation drift: `in_scope` is `:951`; `fx_applied` is `:944`; `AssetTotals::empty` is `:657`; the narrow window is `:858`/`:866`/`:872` | design_critic, codebase_details, impl_readiness | Correct all four, in this spec and in the identity spec §15. |
| A11 | §4.2's body is only a code block; the contract (is `end` inclusive? empty slice? which fields?) hides in a Rust doc comment | structural, impl_readiness | Move the contract into prose. |
| A12 | §2 is a third restatement placed after the trace it summarises | structural | Fold into front matter. |
| A13 | §8's rounding bullet analyses residue; the real effect is sum-vs-per-lot rounding, and it fails safe | design_critic | Reframe; keep the "no epsilon" instruction. |
| A14 | §9 step 1 should say why dead code won't trip clippy (`src/lib.rs` exists) | design_critic | One clause. |
| A15 | §7's "for every fixture the engine tests already use" is not executable — fixtures are inline literals across ~30 test fns | codebase_details | Either extract a named corpus first, or name the specific fixtures. |
| A16 | §7's equivalence test cannot be database-free (`replay()` takes `&DbPool`; `empty_pool()` makes a real Postgres DB) | codebase_details, impl_readiness | Say so, and name `common::offline_pricing_service()` / `seed_transaction_at` / `seed_daily_prices` for the regression tests. |
| A17 | Existing test `a_window_end_on_a_non_trading_day_reports_the_close_it_used` breaks and is unlisted | impl_readiness | List it with its new expected values. |
| A18 | §6(a) reorders which rate error surfaces first for a foreign **open** position | impl_readiness | One sentence making it a decision rather than drift. |

## Category B — CONTEST: decisions the operator must make

**B1 — Is there a predicate at all?** *This is the decision; everything else follows.*

Four shapes were proposed across the round. The spec adopts none of them and invented a fifth.

| Shape | Mechanism | Cost |
| --- | --- | --- |
| **(i) two-pass** | run `replay_at` with a zero price **before** the FX prefetch at `:959`; if `open_lots` is empty, emit the flat row and `continue`; otherwise fetch pair + close and run again | one extra in-memory `replay()` per *open* asset (per-tx `get_rate` reads, warm and indexed). No new model. §4.1, §7's equivalence test and §8's headline risk all disappear. |
| **(ii) split `replay_at`** | expose the lot pass and the price mark separately; caller asks the engine once, then marks | one pass, one source of truth; a larger refactor of an existing public function and a more complex call site. |
| **(iii) predicate, but lot-derived** | a price-free pass reusing the engine's eligibility filter and `min()` cap, and **consolidating** `stats_engine.rs:216-262` onto it so the model count stays at two | keeps one pass; still a new function whose equivalence must be pinned. |
| **(iv) as written** | scalar running total, unclamped, no eligibility rule | **rejected by four reviewers** — provably reports open positions as closed, fails its own mandated test on an existing fixture. |

Note: the identity spec §15 already named (i) and (ii) and preferred (ii). This spec then
invented (iv). The elephant recommends **(i)** — smallest diff, the engine is the only
authority, and it fixes the FX leg as a side effect rather than as a second change — with
**(ii)** as the alternative if a double `replay()` is unacceptable.

**B2 — Does the openness check get hoisted above the FX pair prefetch (`:959`)?**
Required by B1(i)/(ii). Consequence to accept: a flat foreign-currency asset stops needing the
pair series at all. A residual limitation must be stated either way — `replay()` still needs a
rate at every transaction date, so a flat foreign asset with no *historical* rates still
cannot be reported, and that is correct.

**B3 — Does `calculate_lots` get the same reorder?** Its `current_price_base` conversion at
`:809-824` precedes `replay()` at `:826` with no empty-input early return, and the undated
route maps any engine error to a **500** (`analytics.rs:205-209`). Either apply it or record
why the undated path is exempt.

**B4 — Is change (c) in this change at all?** It fixes no refusal and, in `stats_engine`, can
*move* a figure (the fallback price back-fills every date in a daily series; a position open
mid-window and closed before today would be zeroed on its open days, changing `twr` and
`daily_returns`). zoom_out: drop it, or keep only the `analytics.rs:187` half where the
question genuinely is "open now". The elephant agrees — the `stats_engine` half is a different
change with a different question per call site.

**B5 — What do a closed position's sell rows and CSV cells carry?** `ReportRow::sold_lot` and
`unmatched` currently pass `Some(price_date_used)` / `Some(price_source)`; in the live case the
sell is inside the window, so rows exist. Null provenance is a user-visible change to the tax
CSV and needs a named assertion, not an inference.

**B6 — Is `open_quantity_at`'s return a `Decimal` or a `bool`?** Only `<= 0` is admissible;
returning a magnitude invites a caller to display a number that means nothing (over-sell makes
it negative, split residue makes it dust-positive). A boolean also dissolves §8's epsilon rule.

## Settled findings

None yet — round 1.

## Round 1 resolution — applied 2026-12-01

The operator chose **auto-accept Category A plus the elephant's B recommendations**. The spec
was rewritten rather than patched, because B1 removed a section rather than repairing it.

| Decision | Outcome |
| --- | --- |
| **B1** — is there a predicate at all? | **No.** Shape (i), the two-pass. `replay_at` runs with a zero price before anything is asked of a provider; if `open_lots` is empty the flat row is emitted and the asset is done. §4.1's equivalence argument, §4.2's predicate, §7's six unit fixtures, the three-strategy equivalence test and §8's headline drift risk are all **deleted** — there is nothing left to be equivalent *to*. D1 records shape (iii) as the named fallback and requires that it consolidate `stats_engine.rs:216-262` rather than sit beside it. |
| **B2** — hoist above the FX prefetch | **Yes**, and the consequence is stated: left at `:959` the prefetch still runs for a flat foreign asset and still fails closed with `missing.add_rate`, which is the same refusal in a different hat. |
| **B3** — `calculate_lots` too | **Yes**, as D3 / §5.3. It can 500 a whole portfolio today, so the undated path is not exempt. |
| **B4** — is change (c) in scope | **Half.** The `analytics.rs:187` half stays (§5.4). The `stats_engine` half is dropped as D4: it asks a per-date question with a window-end predicate and can move `twr`. |
| **B5** — row and CSV provenance | `None`, with a named CSV assertion in §7 rather than an inference. `render_row` already defaults those cells to empty (`report_csv.rs:139-140`). |
| **B6** — `Decimal` or `bool` | **Moot** — the predicate no longer exists. |

All 18 Category A items applied, including the four citation corrections propagated into the
identity spec's §15 (`in_scope` is `:951`; the narrow window is `:858`/`:866`/`:872`;
`fx_applied` is `:944`; the "takes no current price" comment belongs to `sell_breakdown`, not
`replay` — the substance survives via `replay()`'s signature at `:639-647`).

Structural repairs beyond the text: Goals added beside Non-goals, the one-sentence defect
promoted to a Problem Statement at §1, and a numbered **Decisions** section in the sibling
spec's `D`-form with `*Rejected:*` lines and `Implements:` back-references — not a bolted-on
"Alternatives Considered", which was the point structural made.

Two claims were verified before being written down rather than asserted:

- `get_rate`'s fallback fetches and persists a whole `FX_SERIES_WINDOW_DAYS` window and caches
  it in memory (`currency_service.rs:517-553`), so the two-pass costs **at most one** extra
  window fetch, not one per transaction. Without this the two-pass would have been an
  N-calls-per-open-asset regression dressed as a fix.
- For a same-currency asset `replay()` spends no rate at all (`tax_engine.rs:652`), so the
  second pass is pure in-memory arithmetic — which is the live case.

One new residual risk added, from the FX verification: a flat foreign-currency asset with
unreachable **historical** rates still cannot be reported, because `replay()` converts every
realized leg at its own transaction date. Narrower than the original bug and correct; §8 says
so rather than leaving it to be discovered.

---

# Round 2 — 2026-12-01

Five fresh reviewers, no prior report given to them (anchoring on round 1 would defeat fresh
context; per the loop's rule an applied fix does not settle a finding, so a re-reported finding
means the fix failed).

| Reviewer | Blockers | Majors | Nits |
| --- | --- | --- | --- |
| design_critic | 2 | 9 | 5 |
| codebase_details | 2 | 5 | 6 |
| structural | 2 | 6 | 6 |
| implementation_readiness | 2 | 7 | 3 |
| zoom_out | 0 | 6 | 6 |
| **Total** | **8** | **33** | **26** |

**NOT CLEAN.** The 8 blockers collapse into **two distinct defects**, each found independently
by four or five reviewers, and both were introduced by the round 1 rewrite rather than
inherited:

- **RB1 — §5.2's `continue` skipped the portfolio rollup.** The five `totals.*` accumulations
  (`analytics.rs:1063-1067`) sit after the row loops, so a flat branch that continues drops
  every closed position's realized P&L out of `report.totals` — the headline figure, and the
  exact class of silent money bug the spec exists to remove. `tax_report_test.rs:347-350`
  would catch it, but a change list must not depend on the suite to notice a step it omitted.
- **RB2 — §5.3/§5.4 fabricated a zero `current_price`.** `AssetTaxSummary.current_price`
  (`schemas.rs:194`) is non-`Option` and printed in `PortfolioDetail.tsx:377` and under a
  `Price` header on the **printable statement** (`PortfolioStatement.tsx:80,91`). The spec
  violated its own "do not fabricate a zero close" rule, in the one place it is printed on
  paper.

## Round 2 resolution — applied 2026-12-01

Three design reversals, each proposed independently by two or more reviewers:

| Reversal | Reason |
| --- | --- |
| **§5.4 cut entirely** (skip the undated route's `get_price`) | No mechanism — flatness is only knowable after `replay()` runs, so the only cheap predicate there is the scalar D1 rejects, on the hottest path in the app. Not figure-neutral either (RB2). And D4 defers the identical `stats_engine` cleanup on exactly the right grounds; that standard applies here too. Recorded as D6's `*Refusal:*` rather than silently dropped. Three changes is the right size. |
| **The FX prefetch stays put**; only the fail-closed `add_rate` becomes conditional | My "same refusal wearing a different hat" argument was wrong: a flat position *has* sells, sells have realized legs, realized legs need transaction-date rates. The prefetch is the call that produces the figures the flat row carries. Moving it makes pass 1 cold for no gain. |
| **Reuse `AssetTotals::empty` + two assignments**, no new constructor | It already produces the flat shape, differing in two fields; and the new constructor could not be written from `DatedReplay` alone — `realized_in_window` comes from the call site's `in_window` closure (`analytics.rs:1019-1021`), which needs `requested_from`. |

Plus: the `continue` is gone (the per-asset tail runs once, after the branch); D3 now carries a
field table for the early return, because "the zero-market-value summary" is ambiguous in
exactly the fields that matter and `test_sell_breakdowns_sum_to_asset_realized_pnl` fails on
the wrong reading; G1 is restated (it promised what §8 says is impossible) and G2 scoped to the
tax-report path (D4 delivers the unscoped version to nobody); D2's cost bound is **withdrawn**
rather than reworded — three reviewers killed it from three angles (wrong mechanism, cold first
pass, and the 365-day window ending at each requested date), so the document now states the
mechanism that does bound the cost (persistence, `currency_service.rs:528`) and says plainly
that the double pass is **not measured**, with the benchmark that would settle it.

New obligations the change list now owns (§5.4): a `docs/release-notes/` entry, correcting
`2026-11-30-provider-404-is-no-data.md` (which tells users to "record a price for it" for this
exact case), correcting `docs/roadmap/pricing-identity.md`, the deadline-guard placement plus
the `build_tax_report` doc-comment sentence it invalidates, and the `missing_prices` →
`missing_rates` classification flip. §7's broken-test list roughly doubled and now names the
tests that must *keep* passing, including `an_unpriceable_symbol_is_a_422_that_names_the_symbol`
as the invariant guard against over-skipping — the dangerous failure mode is an open position
classified flat and valued at zero.

Two reviewer "corrections" were themselves wrong and were not adopted: the `stats_engine` floor
is `:255` (not `:256`) and the CSV headers are at `:35` (not `:34`), both verified. Roughly a
dozen genuine citation slips were fixed — the rewrite moved text faster than pointers were
re-checked, which is the cost of a rewrite over a patch.

Spec grew 321 → 472 lines. Convergence counter stays at **0 clean rounds**; round 3 required.

---

# Round 3 — 2026-12-01

Five fresh reviewers again, no prior report given to them.

| Reviewer | Blockers | Majors | Nits |
| --- | --- | --- | --- |
| design_critic | 2 | 8 | 6 |
| codebase_details | 3 | 7 | 10 |
| structural | 1 | 10 | 7 |
| implementation_readiness | 2 | 6 | 8 |
| zoom_out | 2 | 4 | 7 |
| **Total** | **10** | **35** | **38** |

**NOT CLEAN.** Five distinct blocker clusters, and the diagnosis is that the round 2 rewrite
had turned the document into a diff of three drafts:

- **RB1 — D2 and §5.2 gave opposite rules for the same `add_rate` branch.** All five reviewers.
  Line 136 said "only when the first pass finds open lots"; line 303 said "if `open_lots` is
  empty … call `missing.add_rate` now". The negation of each other, in one document.
- **RB2 — D3's `current_price` row, §5.3's mechanism and §7's undated test were mutually
  unsatisfiable.** Four reviewers. "Converted as today" *is* the `Utc::now()` lookup §5.3
  removes; skipping it prints an unconverted asset-currency number under a base-currency
  `Price` header — the currency-mixing D6 existed to prevent.
- **RB3 — §7's FX fixture was not constructible at all.** The prefetch and `get_rate`'s DB path
  apply the same `stored_window_is_fresh` rule to the same rows, so "legs available, valuation
  date unavailable" cannot exist at the route.
- **RB4 — `D7` was referenced and never written.**
- **RB5 — D5 and §5.2 described mutually exclusive shapes for the same flat row**, making D5 a
  no-op decision.

## Round 3 resolution — applied 2026-12-01

**The core mechanism changed again, to something simpler.** zoom_out produced a design this
document had never weighed: keep today's order entirely and handle the missing close **on
failure** — when `resolve_close` returns `NoData`, run `replay_at` with a zero price then, and
emit the flat row only if `open_lots` is empty.

It is better, and the reason is that §5.1 already does the heavy lifting: with the early return,
a flat asset never fetches a valuation-date rate whatever close it was handed, so the
failure-driven shape needs no second pass on the working path. Adopting it deleted, in one move:
the double `replay()` for every open asset, §8's unmeasured-cost risk, the entire deadline
paragraph (three reviewers had proved its claim inverted), the prefetch-capture machinery, and
the unconstructible FX fixture. RB1, RB2 and RB3 all fall out of the same cut.

Uniform null provenance — the one real argument for deciding flatness in advance — survives
anyway, because it is a property of the flat branch, not of when flatness is decided.

Two further cuts, both recommended by zoom_out and accepted:

- **The `calculate_lots` half is cut to §10.** Different symptom (a whole-portfolio 500, not a
  refusal), different route, foreign-currency only — the reported case never touches it — and
  only partially fixable. D5 now records it as a refusal with the `current_price` question
  spelled out for whoever picks it up.
- **Round-by-round narration stripped.** "Four reviewers broke it three different ways" and
  its cousins live in this file, not the spec.

Also: `AssetTotals::empty` is no longer reused, which kills RB5 *and* the false-doc-comment
problem two reviewers raised — the `Option`-locals shape makes the constructor unnecessary.
The prefetch over-refusal is recorded in §10 as a distinct pre-existing defect rather than
quietly fixed by machinery that existed to satisfy a mock. §10 now gives all three deferred
defects a home, including the `stats_engine` silent-zero-on-open-positions finding that three
reviewers called the most consequential discovery in the document.

Spec shrank 472 → 435 lines, three commits → two, and the change list is now two code changes
plus artifacts.

Convergence counter: **0 clean rounds**. Round 4 required.

---

# Round 4 — 2026-12-01

Five fresh reviewers again.

| Reviewer | Blockers | Majors | Nits |
| --- | --- | --- | --- |
| design_critic | 1 | 6 | 2 groups |
| codebase_details | 1 | 4 | 4 |
| structural | 1 | 4 | 8 |
| implementation_readiness | 4 | 4 | 6 |
| zoom_out | 1 | 3 | 4 |
| **Total** | **8** | **21** | **~24** |

**NOT CLEAN — but no reviewer objected to the mechanism.** design_critic said outright it
"could not break it". Every finding was a specification gap or a consolidation error, not a
design flaw. That is the first round where that has been true.

**The single blocker, found by all five:** §6 and §7 assert uniform provenance — a flat asset
whose close *is* reachable reports the same nulls — and §5 implements only the `NoData` branch.
The `Ok(found)` arm at `analytics.rs:986` still binds `Some(price_date_used)` /
`Some(price_source)`, so §7's uniformity test fails against §5 as written, and the
`a_window_end_on_a_non_trading_day…` expectation is wrong in the other direction (its `SOLDIT`
close is seeded and fresh, so it arrives on the `Ok` path, not the probe).

**A genuine fork, and the first one where the reviewers disagreed with each other.** Four
reviewers said: add the third edit, null provenance when `open_lots` is empty on both paths.
zoom_out said the opposite: drop the uniformity claim, keep the resolved close's provenance,
convert the uniformity test into a pin that it survives — fewer edits, and "a close that *was*
read and *was* fresh is true information, not a lie."

**Uniformity was adopted, for a reason none of them gave.** Under the non-uniform reading a tax
document's contents depend on whether a provider happened to answer: two users with the same
closed position, one with cached prices and one without, get different CSVs, and one user's CSV
changes when a cache expires. Provenance that varies with cache state is worse than provenance
that is absent. Recorded as D3's first rejection so the argument survives the round.

Other repairs:

- **A failed probe is now inconclusive** and preserves today's payload (`missing.add_price` +
  `continue`). One change kills three findings: the `missing_prices` → `missing_rates`
  re-classification, the fourth user-visible change reviewers 1/2/4 demanded, and the new
  `continue` that made the old invariant unsatisfiable.
- **The probe's result is consumed by the tail**, so no asset ever runs `replay()` twice — D2 and
  §8 had both claimed it did.
- **Rust-level defects fixed**: the `match` initialises a tuple binding and arms do not fall
  through, so the types are now stated (`close: Option<Decimal>` etc.); `open_lots` is a field,
  not a method; `TaxLotEngine::replay_at` was missing its path.
- **§5.1's second justification withdrawn**: the doomed valuation-date rate fetch it claimed to
  remove cannot occur at the route, because the prefetch refuses first — §7 already said so.
- **"Deadline: unchanged" corrected**: no check is added or removed, but the probe adds
  post-last-check work where the `NoData` path made none, and the cited doc comment says the
  fresh-but-short state falls through to the provider anyway.
- **§5.3 became instructions, not intents**: filenames for both new artifacts, the verbatim
  doc-comment replacement, and an explicit note that `AssetTotals::empty`'s comment must *not*
  be harmonised. zoom_out also improved the convention: shipped release notes get a **supersede
  marker**, not a rewritten body — the corpus should not describe a history that did not happen.
- **A second falsified release note** (`2026-11-09-tax-report.md`) and **frontend copy that the
  change makes false** (`ReportControls.tsx:114-115`: "Changing the dates or the strategy will
  not produce it" — after this change, moving the window past the sale does).
- **G1 qualified**: it held for same-currency assets and could fail for foreign ones.
- **§6's ambiguity claim moved to the right artifact**: in the CSV the two states are
  distinguished by row presence, since an out-of-scope asset emits no row at all.
- **Strategy-independence stated**: `qty_to_sell.min(lot.qty)` (`tax_engine.rs:729`) means lot
  quantities never go negative, so FIFO/LIFO/HYBRID agree on flatness. The design relied on this
  and never said it.
- D4 and D5 cut to a paragraph each; round archaeology stripped; `PriceSource::NotApplicable`
  rejection given a real home under D3; D4 given a forward pointer.

Two reviewer corrections were checked and rejected: the `stats_engine` floor is `:255` (not
`:256`) and `a_dated_report_sums_its_own_rows…` is at `:306` (not `:304`). The sibling spec's
inherited `:866`/`:872` drift was fixed at the source.

Spec grew 435 → 517 lines. zoom_out is right that it is larger than the change needs, but round
4's growth is the types, control flow and artifact instructions reviewers could not implement
without — the prose cuts landed in §4, not in §5.

Convergence counter: **0 clean rounds**. Round 5 required.

---

# Round 5 — 2026-12-01

Five fresh reviewers again.

| Reviewer | Blockers | Majors | Nits |
| --- | --- | --- | --- |
| design_critic | 1 | 8 | 4 |
| codebase_details | 1 | 1 | 5 |
| structural | 2 | 7 | 11 |
| implementation_readiness | 1 | 6 | 7 |
| zoom_out | 1 | 4 | 3 |
| **Total** | **6** | **26** | **~30** |

**NOT CLEAN. The loop has now run five rounds with zero clean rounds and has reached its cap.**

**The one blocker, found by four reviewers independently (and by the author before the round
finished):** §5.2's sketch wrote `replay_at(...).await?` in the `Ok` arm. `replay_at` returns
`anyhow::Result`, `ReportError` has no `From<anyhow::Error>`, so it does not compile — and the
catch-all conversion an implementer would reach for replaces the three-way arm that maps
`ProviderUnavailable` → 503 and everything else to `missing.add_rate` + `continue`, turning a
missing rate into a whole-report 500. The prose four lines below said that arm "stays as
written", so the snippet and the prose contradicted each other. zoom_out noted this is the same
defect class as round 3's RB1, and that in this document a snippet/prose contradiction in §5.2 is
what gets built. Fixed by showing the nested `match` with its three branches named.

**Convergent findings (2+ independent confirmations), all fixed:**

- `close` was a dead binding — the tail's only consumer was the `replay_at` call the sketch had
  already moved into the arms. Dropped; one fewer local, one fewer `Option`.
- The inconclusive-probe test asserted **today's behaviour backwards**: for a foreign asset the
  pair prefetch runs before `resolve_close`, so an unseeded pair yields `missing_rates`, not
  `missing_prices`; and a pair seeded fresh at the transaction dates makes the probe *succeed*,
  so the arm D2 calls load-bearing had no test at all. Third round running in which a §7 test
  would not exercise its target branch. Fixture now states both halves of the seeding and why
  each is required.
- The FX test needed the opposite seeding, and `fx_fixture` already provides it.
- `ReportControls.tsx:114-115` was an open decision inside the change list, flagged three times.
  **Decided: delete `"the dates or"`,** leaving "Changing the strategy will not produce it" —
  true before and after. No test pins the sentence, so the cost is one new assertion.
- D6 item 2 claimed provenance was nulled "on both routes' payloads"; the undated route's
  `AssetTaxSummary` has no provenance field and D5 refuses to touch it. D6 is what the release
  note reproduces verbatim, so the scope error would have shipped to users.
- The uniformity test duplicated an existing test that is already a flat-asset-with-reachable-close
  case. Folded into an extension rather than a second test.
- The instruction to add a flat case to the `replay_at`/`calculate_lots` equivalence pin was
  **unactionable**: that pin is USD/USD comparing open-lot fields, and a foreign flat case cannot
  call `calculate_lots` at all — that is D5's own unfixed defect. Dropped.
- `Some(…)` wrappers at `:1045-1061` and `:1070` understated as "pass them through".
- Supersede markers had no text or placement; regeneration commands were unnamed. Both now literal.

**New, and the most consequential single finding of the round:** the uniformity rule creates
`fx_applied: true` with `fx_rate_date_used: null` on a flat foreign asset, and the test suite's
own comment calls that pairing "the cell that lies" (`tax_report_test.rs:580-582`). `fx_applied`
has no doc comment, so the reading existed only in the author's head. The pairing is defensible —
realized figures really are converted, at transaction-date rates — so uniformity stands, but
§5.3 now requires a doc comment saying so.

Also: the probe's `Err(_)` swallowed `sqlx::Error` into a non-retryable 422 with no trace (now a
`WARN`, per the `analytics.rs:192` convention); an `expired()` check was added before the probe;
§8's "one indexed read" contradicted §5.2's own deadline paragraph and is restated as HTTP with
retries and a quota dimension; D6 gained the SPLIT-only/zero-quantity case, which is real,
user-visible, and was in neither D6 nor §7; §6's disambiguation heuristic named `realized_pnl`,
which is not a field of `AssetTotals` at all, and the correct signal is non-zero
`realized_cumulative` since `realized_in_window` is 0 for the live case; a Deployment / rollback /
post-deploy-confirmation section was added, which every sibling spec has and this one lacked; and
the round archaeology finally came out, including a review-round counter sitting in the Status
field.

**Reviewer claims checked and rejected:**

- zoom_out's §2/§15 duplication is real and the `:975-999` vs `:976-999` drift proves it; §2 was
  compressed and the two documents now cross-reference rather than both transcribe.
- structural's M4 concluded the inconclusive arm is **untestable at the route**. Rejected after
  measuring both freshness calls: the prefetch anchors on `window.to` over `FX_SERIES_WINDOW_DAYS
  = 365`, `get_rate` anchors on each transaction date over `FX_LOOKBACK_DAYS = 30`. Different
  anchor, different span, so the state is constructible — which is what reviewers 1, 2 and 4
  specified.
- implementation_readiness's nit 14 claimed `report_csv_test.rs:453` and `tax_report_test.rs:306`
  were off by one. Both are the `async fn` lines; checked directly.
- design_critic's `stats_engine` floor at `:256` and `fx_pricing_test.rs:174` were both wrong
  again; `:255` and `:173` are correct, and `:174` had been adopted from round 4's reviewer.

**The loop's own recommendation, recorded because it overrides a mechanical reading of the
convergence rule.** zoom_out: *"The loop has run four rounds with zero clean rounds and its growth
is now review-driven rather than defect-driven; the ratchet should be broken by
approving-to-implement-with-edits, not by another fanout."* It found the mechanism correct and
minimal, tried to break it through the SPLIT, over-sell, sell-before-buy, deadline and mixed
rate/close states, and could not. Its three unblockers are all applied above.

Spec 517 → 550 lines: it **grew**, despite the cuts. The author's commit message claimed a
shrink to 400 and that claim was false; this paragraph is the correction.

Two of zoom_out's three identified cuts were made (§2's duplicated trace compressed, the
twelve-name not-breaking list moved here) but were smaller than the additions: the corrected
§5.2 sketch alone is roughly twice the length of the one it replaced, and Deployment, the
`fx_applied` contract and the SPLIT case all added lines. The largest identified cut —
deduplicating the three deferred defects out of D4/D5/§8, worth ~70-80 lines — was not made.
Recorded here so a later pass does not re-measure it.

Convergence counter: **0 clean rounds, cap reached.** Next step is the operator's call, not
another automatic fanout.

---

# Appendix A — existing tests verified unaffected (round 6)

The spec's §7 delegates its "no other existing expectation changes" claim to this file. Round 5
wrote that delegation and never wrote the content, which three reviewers flagged as a dangling
pointer. This is that content, assembled from the independent checks of round 6 reviewers 1, 2 and
4 — each grepped `tests/` for `price_date_used|price_source|fx_rate_date_used|PriceSource` and
reached the same conclusion.

**Route-level provenance assertions exist in exactly two places**, both in `tax_report_test.rs`:
`:480/:481/:483-485` (`a_window_end_on_a_non_trading_day_reports_the_close_it_used`) — the one test
the spec changes — and `:607/:610/:630/:637-639`
(`a_dated_fx_report_converts_to_base_currency_and_reports_the_rate_date_it_used`), whose asset has
4 units open and is therefore unaffected.

| Test | Why it is unaffected |
| --- | --- |
| `the_window_selects_the_sells_but_not_the_lots_behind_them` | asserts no provenance cell |
| `a_dated_report_sums_its_own_rows_and_agrees_with_the_undated_summary` (`:306`) | asserts realized figures only; undated route untouched (D5) |
| `a_same_currency_asset_never_reports_a_rate_date` (`:647`, assert `:661`) | `fx_rate_date_used` is already `None` for same-currency, before and after |
| `a_missing_fx_pair_is_a_422_that_names_the_pair_not_a_symbol` | exits at the pair prefetch, before `resolve_close` |
| `a_provider_outage_is_still_a_503_and_names_no_symbol` | exits at the `CloseFailure::Provider` arm |
| `the_deadline_fails_closed_instead_of_returning_a_partial_report` (`:840`) | `Duration::ZERO` trips the pre-existing guard before the probe |
| `an_unpriceable_symbol_is_a_422_that_names_the_symbol` (`:864`) | same-currency, buy-only, so the probe finds open lots and the payload is byte-identical |
| `a_window_with_no_rows_is_a_header_and_nothing_else` (`report_csv_test.rs:453`) | asserts `realized_cumulative != 0`; no provenance cell |
| `report_csv_test.rs` `csv_fixture` (`:53`) | buys 30 units 2024-06-01, open at 2024-06-30, so cells stay non-null |
| `fx_pricing_test.rs:114`, `:173` | call `calculate_lots` directly, which this change does not touch (D5) |
| `tax_engine.rs:465`, `:496`, `:526`, `:560` | direct `replay_at`/`calculate_lots` unit tests; each holds an open lot or is USD/USD |
| constructor tests at `tax_report_test.rs:136`, `:175`, `:221` | build rows directly, do not go through the route |

Supporting facts: `replay_at` has exactly one production caller (`analytics.rs:995`), so §5.1's
blast radius is one call site; `frontend/src/types.ts:185-200` already types all three provenance
fields `| null`, so no hand-written frontend type change is owed; `check_pricing_seam.sh` bans only
`CurrencyService::new()` outside `src/main.rs`, so a test using `crate::offline_pricing_service()`
satisfies it.

---

# Round 6 — 2026-12-02

Five reviewers again, but reviewer 5 (`egm-zoom-out`, `0589bb30`) **timed out at 30 minutes with no
report** and was resumed as `2f1f53b6` with instructions to deliver from what it had already
verified. It did, marked its unverified checks as such, and its resumed report is included below.

| Reviewer | Blockers | Majors | Nits |
| --- | --- | --- | --- |
| design_critic | 1 | 7 | 8 |
| codebase_details | 1 | 7 | 7 |
| structural | 2 | 5 | 5 |
| implementation_readiness | 0 | 4 | 7 |
| zoom_out (resumed) | 2 | 3 | 4 |
| **Total** | **6** | **26** | **~31** |

**NOT CLEAN — and every blocker and major this round was a defect created by round 5's own edits.**
That is the round's real finding, and reviewer 5 named it: *"Rounds 4–6 produced only defects
created by the previous round's edit — the loop is now perturbing the document faster than it
improves it."*

**The six blockers were two events, replicated:**

1. **The §10 insertion broke 13–14 internal pointers** (four reviewers independently). Round 5
   inserted `## 10. Deployment` and pushed Follow-ups to §11 without renumbering a single
   reference. The damaging one: §5.3 told the implementer to create the roadmap file from "§10.1",
   which now resolves to the *Deploy* bullet — followed literally, an empty roadmap file. Fixed by
   renumbering all pointers to §11.x and verifying zero `§10` references remain.
2. **The probe `Err` arm did what D2 forbids** (reviewers 4 and 5). Round 5 added a `WARN` to
   satisfy the "no trace" half of a round-5 finding and left the "classification" half: the
   catch-all converted a `sqlx::Error` into a non-retryable 422 naming a symbol, in the same
   snippet whose comment explains why that is wrong. **Decided:** the probe arm downcasts
   `sqlx::Error` → `ReportError::internal` exactly as the `Ok`-path arm does, then treats anything
   else as inconclusive. Noted as untestable by construction — no fixture can force a database
   error mid-probe — with the mirror-to-`:1008` argument stated instead.

**Other repairs, all convergent:**

- **The post-deploy check had a baseline that cannot exist** (reviewers 2, 4, 5): it asked for a
  diff against the pre-change report, and that report answers 422 — the entire premise of the
  document. Rewritten to state the invariant directly: `GTQ1`'s realized figures equal the undated
  route's, its market value/cost basis/unrealized are 0, other assets unchanged against a window
  that did succeed.
- **`fx_fixture` cannot be "made flat"** (reviewers 1, 2, 4, 5): it is shared with a money test
  asserting `market_value 468.0`, `cost_basis 348.0`, `unrealized_at_end 120.0` and a 4-unit
  `OPEN_LOT`. Now: call it from the new test and sell the remaining 4 units **on the existing
  2024-03-08 date**, since a new date breaks `PRICE_WINDOW_FRESH_DAYS = 4`.
- **The CSV assertion could not cross the test-binary boundary** — `fx_fixture` is private to
  `tax_report_test.rs`. Moved into that binary with `&format=csv`.
- **The enumeration I claimed to move but never wrote** (reviewers 1, 2, 3, 5). Written as
  **Appendix A** of this file, sourced from the three reviewers who independently grepped for
  provenance assertions and agreed, and the spec now points at it by name.
- **`no_rate_error` was the wrong error** (reviewers 1, 2): a 404 propagates `PricingError::NoData`
  via `classify_chart_failure` (`currency_service.rs:329-332`); `no_rate_error` only occurs when
  the provider *succeeds* with an unusable series.
- **`ReportControls.test.tsx:180` does pin the paragraph being edited** — by its first clause, so
  the edit survives, but the spec's stated reason ("no test pins it") was false. Now: amend the
  test at `:168` rather than adding a parallel case, and note the whitespace and the stale
  developer comment at `ReportControls.tsx:102-104`.
- `seed_fx` (`tax_engine.rs:45-57`) already exists and does exactly what the spec told the
  implementer to hand-roll.
- The SPLIT-only test would have been a no-op with prices seeded; the inconclusive-probe test is
  now labelled a guard rather than a red-green test; a partial-sell guard was added, since the
  existing buy-only guard cannot see a "has sold at least once" over-skip.
- Two in-repo comments that assert the now-relaxed `fx_applied` invariant are added to §5.3, plus
  the pre-existing 17-line anchor drift at `tax_engine.rs:941-943`, and the sibling spec's
  `975-999` → `976-999` drift that round 5 cited as proof of duplication and then left in place.

**Reviewer claims checked and rejected:** implementation_readiness again claimed
`schemas.rs`'s `Option` trio is at `568-570` and `stats_engine`'s per-date loop at `246`; both are
wrong for the third round running (`:568` is `asset: &Asset`; `:245` is `for &date in &dates`).
structural's claim that `analytics.rs:1019-1021` is not the `in_window` closure is also wrong — it
is.

**Size: 550 → 629 lines. It grew by 79.** Stated plainly because round 5's record claimed a shrink
that had not happened. The growth is the probe downcast, the two markers, the fixture mechanics,
the partial-sell test and the §5.1 comment/anchor instructions — all of it content reviewers
demanded, none of it design.

**Reviewer 5 reversed its own round-5 demand for the deduplication cut**, and its reasoning was
adopted over structural's: *"a large re-flow is precisely what produces pointer breakage of the B2
kind. Freeze the structure."* The ~50-line deferred-defect dedup is therefore **deliberately not
done**, recorded as a decision rather than an oversight.

**Stopping rule adopted from reviewer 5:** stop the fanout after this round's repairs; verify by a
diff-only re-read of the touched regions; replace the next review with a post-implementation diff
review where the tests actually run. Its distance estimate: ~1 engineer-day, and its observation
that the spec is not the bottleneck — the fixture anchor arithmetic
(`PRICE_WINDOW_FRESH_DAYS` / `FX_LOOKBACK_DAYS` / `FX_SERIES_WINDOW_DAYS`) has been re-specified
three consecutive rounds and will be settled by running tests, not by reading prose again.

Convergence counter: **0 clean rounds.** Round 6 was the operator's explicit call beyond the cap.
