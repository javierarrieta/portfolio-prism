# The price tables: an asset's closes belong to the asset

- **Date:** 2026-12-03
- **Status:** **Implemented on this branch, and reviewed twice 2026-12-06.** The plan exists
  (`2026-12-03-price-table-split.md`) and Tasks 1–6 of it landed in `d8c254b..dc42efc`: `0008`
  creates and backfills `asset_prices` and `fx_rates`, the price layer and its call sites move to
  the asset key, the bundle keeps its label-keyed shape, and `0009` drops `historical_prices`.
  Where a review changed this document, the decision text now says what was built and why.
- **Predecessors:** `2026-12-01-pricing-identity-design.md` decided this split (D4) and carved it
  out (its §13 slice 3) because it carries the only `DROP TABLE` in the body of work. Slices 1a
  and 1b shipped; this is the third and last.
- **Review records:** `review_report_price-table-split.md` at the repo root — one reviewer reading
  the spec against the shipped code, which the two sibling records at this root
  (`goldfish_review_report.md`, `goldfish_review_report_closed-position.md`) could not do — and
  `goldfish_review_report_price-table-split.md`, the five-reviewer round the siblings went
  through, run against the amended text. Round 1 is not clean: it found a code defect in the
  reviewer's own earlier fix (the audit's pair half compared text where the migration compared
  numbers; fixed in `1ce8276`), the deployment contradiction resolved in §1 below, and the design
  gaps recorded as B1–B6 in that report. **Round 1 is applied.** B2, B3, B4 and B5 are fixed in the
  text below; B1 is recorded as an accepted risk in §10 because the clean fix is a migration this
  slice forbids; and **B6 — nothing pinned the audit to the migration — is closed by deleting the
  duplication rather than testing it** (§5).

Claims marked *measured* were run against the code at `951a0c7` (the tip of the identity work).

## 1. Problem

`historical_prices` is one table holding two different things: an **asset's** closes and a
**currency pair's** rates. It has no owner (`migrations/0001_init.sql` gives it
`PRIMARY KEY (symbol, date)` and nothing else), so:

1. **Writing a price row is one tenant writing market data another tenant reads.** `backup/mod.rs`
   says so in as many words, and `allow_price_restore` exists because of it: a restore is not
   allowed to write prices unless an operator opts in.
2. **An asset's cached history is keyed by a provider's spelling of a symbol**, not by the asset.
   Slice 1b made this visible: after a resolution, an asset is *fetched* by its resolved symbol
   while the table still holds rows under the label, so **one instrument accumulates two
   histories** and nothing joins them. Every report after a resolution adds to the second one.
3. **Renaming an asset silently changes what its history means.** Pre-split a rename detached the
   history: the rows stayed under the old string and the chart went empty — loud, because a gap in
   a report is something a user sees. Post-split the rows follow the asset, so the gap never
   appears and a rename quietly re-labels one instrument's closes as another's. Nobody renames
   today (no route writes `symbol`), but the split moved this failure from loud to quiet, and that
   is worth recording rather than describing as an improvement. §12 carries the precondition.

**Who this deployment has, and which half of this spec that justifies.** Recorded 2026-12-06 at the
operator's word, because the document had been arguing both ways at once: §1.1 frames a price row
as one tenant writing market data another reads, while D2 and §9 justify a nuke-rollback as one
person's book. Both are true, at different layers, and every decision belongs to one of them.

- **Security posture: assume untrusted users.** `auth/oidc.rs` provisions a `users` row for any
  subject the IdP authenticates — there is no enrollment allowlist anywhere in `src/` — so a second
  tenant is one login away. `access.rs` answers every resource through one chokepoint,
  `check_access_gate.sh` fails the build when a route skips it, and `tests/isolation_test.rs` proves
  the boundary. **G1 is worth having on that footing alone**, and this spec does not weaken it.
- **Operational posture: one operator.** One user today. `replicas: 1` with `Recreate` against a
  single database, a process-wide provider budget below what two users would spend
  (`lib.rs` — `RequestBudget::new(10, 10, 20)`), and a bundle that is per-user. **D2's rollback,
  §9's rollout and §10's scale judgements rest on this**, not on the security posture.

The two are reconciled by a precondition rather than by picking a side: **the nuke is an exit only
while one user owns portfolios.** A bundle is per-user — `restore.rs` is *"scoped by `owner_id` and
by nothing else"*, and there is no global export above it — so at two owners the documented
recovery destroys data it cannot put back. `scripts/audit_price_keys.sh` prints that count before
the deploy, so the assumption is checked at the moment it still matters instead of assumed. The
stated goal of **shared portfolios** is what breaks it; that work is
[issue #103](https://github.com/javierarrieta/portfolio-prism/issues/103), needs its own spec, and
carries the same falsifier.

*Measured:* 9 write sites (`stats_engine` ×2, `tax_engine` ×1, `restore.rs` ×1,
`currency_service` ×5) and 4 read sites (`backup/export.rs`, `currency_service` ×3).

## 2. Goals and non-goals

**Goals.**

- **G1.** An asset's closes are owned by the asset: deleting the asset deletes them, and no
  tenant can write another tenant's.
- **G2.** One instrument has one history. Two spellings of the same symbol stop producing two
  sets of rows.
- **G3.** Currency-pair rates remain general market data, not a holding — and are not backed up.
- **G4.** The bundle format does not change. `v2.json` stays; no upgrader is owed.
- **G5.** No figure changes for an asset whose prices are already stored, beyond the truncation
  `close_price TEXT` already implies.

**Non-goals.** Each is recorded with its reason in §12; listed here only to mark the boundary.

- Renaming an asset (no route writes `symbol`).
- The `stats_engine` defect where a delisted position that is still **open** is valued at zero.
- The pair-prefetch over-refusal (closed-position spec §11.2), which refuses reports it could serve.
- An `(isin, exchange)` unique index (needs `NULLS NOT DISTINCT`; identity spec D1).

## 3. Decisions

Each names what it rejects. **Implements:** points at the change that carries it; *Rejected:*
names the option that was weighed and why it lost.

### D1 — Two tables, and the FX half is not optional

`asset_prices(asset_id, date, close_price)` and `fx_rates(currency_from, currency_to, date,
close_price)`. **Implements:** §4 (schema), §5 (backfill).

*Rejected: adding `asset_id` to `historical_prices` and keeping one table.* Cheaper — no restore
remap, no CASCADE change — but it leaves asset closes and FX rates under one key with **two ways
to identify a row**, so every query has to know which kind it is reading, forever, and the
`symbol` column stays as a key that means nothing for half the rows.

*Rejected: splitting asset closes only, leaving FX in `historical_prices`.* Half the work and the
`currency_service` pair path untouched. **This rejection was first written as a naming
preference — "the name is the interface" — which is not a trade-off and cannot be re-evaluated, so
here is what the FX half actually cost and bought.** It cost roughly half of `0008`: a second
backfill, a second conflict rule, a second guard, a second copy of the pair predicate in SQL that
can drift from the Rust one (§5), and a refusal path this spec did not originally sanction. It
bought a canonical pair key — `EURUSD=X` and `eurusd=x` fold to one `(EUR, USD, date)` row instead
of two rows that a text join happens to agree on — and a table that does not lie about its
contents. **The judgement to repeat, not the slogan:** if FX were read rarely and written never,
the cheap half would be right; it is read on every currency-converted report and written by the
same fetch path as asset closes, so leaving it in a table keyed by a provider's spelling would have
kept §1.2's disease in the half of the data that touches every portfolio.

### D2 — Two files, one startup, and the rollback is a nuke

`0008` creates both tables, backfills and guards; `0009` drops `historical_prices`. Two files,
because every commit between the schema change and the last call site has to stay green, and one
file that did both would force them into a single commit. **Implements:** `0008`, `0009`, §9.

**This is a change from what this decision first said**, which was one file "because
`sqlx::migrate!` runs at startup and a partial state cannot be resumed". That reason is wrong, and
the thing that makes it wrong is the thing that makes two files safe: `sqlx::migrate!` runs the whole
directory in one startup, so the deploy still sees one irreversible step — which is what `0009`'s
own header says and what the rollback below assumes. Splitting the file bought per-commit greenness
and cost nothing at deploy time. What the decision always meant — no expand-then-contract window, no
rollback that reads a table which stopped being updated — is unchanged.

**The rollback is: drop the database, deploy, reimport the last bundle.** No down-migration, no
restore remap of old data. What makes that acceptable is the operational posture in §1, not the
security one: one operator, and a bundle that is per-user. **It is an exit only while one user owns
portfolios** — at two, the bundle restores one book and destroys the rest, and
`scripts/audit_price_keys.sh` prints that count before the deploy for exactly that reason.

*Rejected: expand then contract across two **deploys**.* Two migration files shipped (above); what
was rejected is the second deploy and the divergence window it opens — the old table still exists
between the deploys, so a rollback in the middle reads a table that stopped being updated. One
startup versus two is the discriminator. With a nukable deployment the window buys little.

**The backfill stays anyway.** A migration runs on every database, not only the nuked one: a dev
database, CI's service database and each test database (`src/test_db.rs`) are non-empty by the
time later migrations apply. `0008` must therefore be correct on populated data, and its guard is
what proves it.

### D3 — Provider spelling wins; a genuine disagreement refuses the migration

For one asset and one date, the backfill may find rows under two spellings: the label
(`SWDA`) and the resolved provider symbol (`SWDA.DE`). The provider spelling is the more
trustworthy instrument identity — it is what the resolver chose and what every new write uses —
so it wins. When both exist **and the values differ as numbers**, the migration `RAISE`s naming
the asset, the date and both values. **The same rule refuses an FX pair** whose two spellings
carry different numbers (`EURUSD=X` and `eurusd=x` fold to one key); §5 carries the mechanics and
the test. **Implements:** §5, D3's table, `price_backfill_test.rs`.

**"Differ" is numeric, not textual.** `close_price` is `TEXT` and nothing normalised it on the way
in, so `100`, `100.0` and `100.00` are three texts for one price. A formatting difference is not a
disagreement about what the close was, and stopping a deploy over one is not worth a crashloop — so
each group is compared as a number, and the text that survives is the provider spelling's, which is
what a fresh fetch would have written. The exception is a close that will not parse as a number at
all: it cannot be compared to anything, and a migration that guesses when it cannot compare is the
one this file exists to refuse, so a group containing one falls back to textual comparison.

*Rejected: the label wins.* It preserves the exact figures the reports were reading, but discards
the row the resolver's spelling produced, and the "continuity" ends at the first refetch, which
writes under the other spelling anyway.

*Rejected: refuse every row with any sibling under another spelling.* Safest by doctrine, but on a
real book almost every resolved asset has both, so it would refuse nearly everything and force a
reimport every time. Identical values merge silently because there is nothing to decide.

**Two things this decision left unsaid the first time, both now pinned by the shipped SQL.**

- **The claim set is not "the label and a provider symbol" — it is the label plus *every* provider
  row.** `asset_pricing_identity` is keyed `(asset_id, provider)`, so one asset can hold a yahoo
  symbol and an openfigi symbol at once, and `0008` unions them all. Among provider spellings the
  survivor is `array_agg(… ORDER BY from_identity DESC, spelling)` — **alphabetically first**, not
  "the one the fetcher uses". That is a deliberate tie-break in a case D3's rationale never
  contemplated, and a reader auditing a yahoo-versus-openfigi disagreement should know the rule is
  lexical rather than semantic.
- **"Compared as a number" needs a safe cast, and that puts a version floor on this spec.**
  `close_price::numeric` inside an aggregate aborts the whole migration on exactly the junk rows
  the exception exists to tolerate. The shipped queries therefore test
  `pg_input_is_valid(close_price, 'numeric')` in a `CASE` and count the unparseables with
  `count(*) FILTER (…)` — and **`pg_input_is_valid` is Postgres 16+**, which this spec never stated
  while the plan mentioned "Postgres 18" in passing.

### D4 — FX is still global, and that is deliberate

`fx_rates` has no owner. Writing it is still one tenant writing market data another reads, and
`check_access_gate.sh` still cannot see it (it inspects `src/api_routes` and `src/agent/tools.rs`,
and neither reaches a price table). Accepted: a pair is not a holding, so it has no owner to
check against. **Implements:** D5's second function, §7's restore rule.

*Rejected: a rate table per portfolio.* It would duplicate market data by portfolio for an
isolation benefit that does not follow — the reason a pair stays global is **identity**, not cost:
a currency pair is not a holding and so has no owner to attach a row to. (The first draft argued
this on duplication cost, which is the argument §10 uses in the opposite direction for
`asset_prices`; a reader could quote either half against the other.)

**The isolation improvement in this spec is for asset closes only.** Say so rather than implying
the whole table became safe — and say plainly that the multi-tenant goal in §1 sharpens this: with
N tenants, whoever writes `fx_rates` sets the rate every other tenant's reports convert with.
Who may write it is an open question for issue #103, not one this spec answers.

### D5 — Two functions, not one with an enum

`get_historical_prices(asset_id, symbol, …)` serves assets; `get_historical_rates(from, to, …)`
serves pairs. **Implements:** §6.

*Rejected: one function taking an enum of "asset or pair".* Every caller would state which kind it
means at the call site anyway, and an asset id in a pair position becomes a runtime bug rather
than a compile error.

## 4. Schema

```sql
-- Asset closes, owned by the asset. Deleting the asset deletes its history: a close for an
-- asset that no longer exists is not a record of anything, and the alternative (NO ACTION)
-- would make an asset delete fail until the cache was cleared by hand.
CREATE TABLE asset_prices (
    asset_id    BIGINT NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    date        DATE   NOT NULL,
    close_price TEXT   NOT NULL,
    PRIMARY KEY (asset_id, date)
);

-- Pair rates: market data with no asset and no owner. The provider's pair spelling
-- ('EURUSD=X') never appears here; the pair is spelled in currency codes.
CREATE TABLE fx_rates (
    currency_from TEXT NOT NULL,   -- ISO 4217, uppercase
    currency_to   TEXT NOT NULL,
    date          DATE NOT NULL,
    close_price   TEXT NOT NULL,
    PRIMARY KEY (currency_from, currency_to, date)
);
```

`close_price` stays `TEXT`, matching `historical_prices`. Changing it to `NUMERIC` is a separate
decision that would touch every reader and every assertion, and it is not this spec's.

**Two schema facts with consequences:**

- `asset_prices` is the **second cascading FK** in the schema (`asset_pricing_identity` is the
  first). `foreign_keys_test.rs` currently asserts seven FKs and exactly one cascade; it becomes
  eight and two, and its doc comment explaining why a cascade is allowed at all gains a second
  paragraph rather than a changed line.
- Both primary keys are `ON CONFLICT` targets. `asset_prices` takes over from
  `historical_prices`' `(symbol, date)`; `fx_rates` introduces a new one.

## 5. Backfill and guard

Order inside `0008`: create → FX disagreement check → FX backfill → asset disagreement check →
asset backfill → the two post-insert guards. **Each half's refusal runs before its own insert**, and
that ordering is load-bearing: it is what makes the survivor pick in the insert safe (§5's guards).
The drop is `0009`, in the same startup (D2).

**Asset closes.** An asset's accepted spellings are `upper(a.symbol)` **plus every**
`asset_pricing_identity.provider_symbol` row it holds — one per provider, so an asset can carry
more than one (D3). Per `(asset, date)`:

| Rows found | Action |
| --- | --- |
| provider spelling only | copy |
| label only | copy |
| both, same value | copy once |
| both, same number in different text | copy once, keeping the provider spelling's text |
| both, different numbers | `RAISE`, naming asset, date and both values (D3) |
| either value will not parse as a number | compared as text, and any difference `RAISE`s (D3) |
| neither, and no asset claims that symbol | orphan: counted, reported, dropped |

Orphans are **not** an error. A deleted asset's prices are legitimately orphaned, and raising on
them would block every database where anything was ever deleted. They are counted and printed —
by `scripts/audit_price_keys.sh`, not by the migration — and it reads them on the copy the audit
makes of the pre-deploy database, so the number is available before anything is dropped. **That is a
measured constraint, not a style choice:** a `RAISE NOTICE` in `0009` counts them correctly under
`psql -f` and prints nothing under `sqlx migrate run` or the app's `sqlx::migrate!`, because sqlx
swallows notices — so a notice in the migration would be a report that nobody on the deploy path can
see, which is worse than no notice because it looks like a guard. The audit is the channel that
prints, and it runs while the rows still exist: after `0009` the count is unknowable, and §10 carries
that as a cost rather than pretending the migration reports it.

**FX.** Rows whose symbol matches `^[A-Z]{6}=X$` become `(from, to, date, close)`. That predicate
is the shape `currency_service::pair_from_symbol` parses, reimplemented in SQL — the migration
cannot call the Rust function, so there are two implementations of one rule and they agree today
(`an_fx_shaped_symbol_becomes_a_pair_row_in_currency_codes` pins the SQL half). One that matches
nothing is not an error. A pair row that matches the pattern but whose codes are not valid ISO 4217
is copied anyway — validating currency codes is not a migration's job, and the reader treats
unknown codes as unknown. **The agreement domain is narrower than "the same rule":** the Rust
parser uppercases, strips `=X` and requires six characters, so `GB1USD=X` parses in Rust while the
SQL predicate `^[A-Z]{6}=X$` does not match it — such a row is reported as a near-miss and dropped.

**The two halves are not disjoint.** A row can be claimed by both: an asset whose *label* is
FX-shaped is copied into `asset_prices` by the asset half **and** into `fx_rates` by the pair half
(`an_asset_labelled_like_a_pair_lands_in_both_tables`). That overlap is what keeps the unlanded-close
guard non-redundant with the FX half, and it is why the audit's near-miss note says "not migrated
to `fx_rates`" rather than "not migrated".

**One rule, and now one implementation of it.** "Compare as a number; fall back to text when a close
will not parse" used to live in **seven statements across two files** — three in `0008` (the asset
conflict check, the FX conflict check, the FX stranded guard) and four in `audit_price_keys.sh`
(each half's count and each half's detail). They had to agree, and they did not stay agreed: the
migration moved to numeric comparison and the audit's pair half stayed textual, so the audit raised
a false deploy stop over `100` beside `100.0` — found by a reviewer reading both files, not by a
test (`1ce8276`). That is the argument for deleting the duplication instead of policing it.

**So the audit runs the migration instead of predicting it.** It dumps the database, restores it
into a scratch database named `prism_audit_dryrun_<pid>`, and applies `0008` there with
`sqlx migrate run --target-version 0008`. The verdict is that command's exit status; a refusal is
printed in the migration's own `RAISE` words; the row counts are read off the copy *after* the
backfill, so they are results and not the estimates the old script had to explain. The agreement
rule now exists once, in the file that runs on deploy day, and a guard added to `0008` later is
covered by the audit the moment it is written — a property no parity test between two files could
have had. **B6 in the review report is closed by deletion, not by a test.**

Two failure modes that running introduces, both closed in the script:

- **The copy has to be the source.** A restore that silently loaded nothing would migrate an empty
  database cleanly and print `APPLY` over a book about to crashloop. The copy's
  `historical_prices` and `assets` counts are therefore compared against the source's before
  anything is concluded, and a mismatch is `AUDIT FAILED` (exit 2) rather than a verdict. Proven by
  mutation: emptying the copy after the restore makes the script refuse to report at all.
- **sqlx's error suffix lies about location.** It appends `at line N`, where N is an offset into
  what it sent the server — it reported `at line 3939` against a 207-line file — so the suffix is
  stripped. The `RAISE` text names the asset, the date and both values, which is what an operator
  acts on.

What the dry run cannot do is list every conflict at once: `0008` raises inside a `FOR … LOOP` and
aborts on the first, so an operator fixes one and re-runs. The old audit listed ten per half — and
that listing *was* the duplicated code, so it went with it. §10 carries the cost rather than
hiding it.

**FX refuses too, on the same numeric rule.** Two spellings of one pair — `EURUSD=X` and
`eurusd=x` fold to one key — carrying different numbers `RAISE`s, exactly as an asset's two
spellings do. This was not written down when the behaviour was first built; it is here now because a
reader of §5 alone would otherwise finish the section not knowing a pair can stop the migration
(`case_variants_of_one_pair_that_disagree_refuse_the_migration` is the test).

**Two guards, and what they do not prove.** After both inserts, two counts run:

1. a claimed close that produced no `asset_prices` row;
2. an FX-shaped row with no `fx_rates` row **carrying that value** — matching on the key alone can
   never fire, because the other spelling's row always satisfies the key, which is exactly why the
   shipped guard compares the close numerically as well.

Both name what stranded, on `0006:38-61`'s precedent: a migration that raises rather than rewriting
what it does not understand. **What they do not do is verify the backfill against data their author
has not seen.** Each is a post-condition of the insert immediately above it, derived from the same
rows under the same predicates in the same transaction, and `0008` concedes it in its own comment —
the unlanded-close guard "cannot currently fire". They are startup and CI assertions against a bug
in the SQL, which `price_backfill_test.rs` already exercises; a guard whose entire maintenance
history is staying dead is worth deleting rather than inheriting, and this one may be. The check
that faces an unseen population is the audit below — not these.

**Pre-deploy audit.** `scripts/audit_price_keys.sh`, following `scripts/audit_asset_symbols.sh`. It
**runs `0008` against a throwaway copy of the database** and reports what happened: APPLY or REFUSE
in the migration's own words, the row counts the backfill actually wrote, the orphans it did not
carry, the FX-shaped rows with any that fail to parse, and — not a price check — **how many users
own portfolios**, which is D2's rollback precondition and the one number in this report that changes
what the deploy is allowed to do. A migration that raises is a crashloop with its reason in a
container log; the audit is the same event, one command earlier, with its reason on a terminal.

It is heavier than a `SELECT` and says so: `pg_dump`, `pg_restore`, `psql` and `sqlx` on PATH, a
client at least as new as the server (checked up front, because `pg_dump` refusing a newer server
looks like a data problem otherwise), and a role that can `CREATE DATABASE` — on a CNPG cluster
that is usually the admin role and not the app role, so this may need an admin URL. It creates one
database, `prism_audit_dryrun_<pid>`, drops that name and no other, on every exit path including a
kill, and took **1s against a 200,000-row price table**.

## 6. Read and write path

A price row is identified by an asset, not a string, so the price layer takes an `asset_id` where
it caches. All six are methods on `CurrencyService` (`&self`), not free functions; the two
`*_from_db` helpers are module-private except `prices_from_db`, which is `pub(crate)` because
`stats_engine` imports it directly:

```rust
impl CurrencyService {
    pub async fn get_price(&self, asset_id: i64, symbol: &str, isin: Option<&str>, pool: &DbPool)
        -> Result<Decimal>
    pub async fn get_historical_prices(&self, asset_id: i64, symbol: &str, start: NaiveDate,
        end: NaiveDate, pool: &DbPool) -> Result<Vec<(NaiveDate, Decimal)>, PricingError>
    pub async fn get_historical_rates(&self, from: &str, to: &str, start: NaiveDate,
        end: NaiveDate, pool: &DbPool) -> Result<Vec<(NaiveDate, Decimal)>, PricingError>
    async fn price_from_db(&self, asset_id: i64, date: NaiveDate, pool: &DbPool)
        -> Result<Option<Decimal>>
    pub(crate) async fn prices_from_db(asset_id: i64, start: NaiveDate, end: NaiveDate,
        pool: &DbPool) -> Result<Vec<(NaiveDate, Decimal)>>
    async fn cache_price(&self, asset_id: i64, symbol: &str, date: NaiveDate, price: Decimal,
        pool: &DbPool)
}
```

**`symbol` stays alongside `asset_id`**, because it is what the *provider* is asked for. That is
slice 1b's separation and this spec does not undo it: the cache writes by asset, the fetch goes
out by symbol.

**`get_rate(from, to, date)` keeps its signature and contract** — DB first, provider second,
`stored_window_is_fresh` deciding — so `tax_engine`'s three calls and `stats_engine`'s rate cache
do not move. `rate_from_db` reads `fx_rates` by the pair.

**`fx_symbol(from, to)` stops being a database key** and becomes purely the provider's spelling,
used to build a URL. Same demotion 1b performed on asset symbols: a provider dialect belongs at
the edge that talks to the provider.

**Call sites that change:** four in `api_routes/analytics.rs` (`get_price`, `prices_from_db`,
`get_historical_prices`, `get_historical_rates`) plus `resolve_close`, which gains `asset_id`; and
three of the four price-layer calls in `stats_engine.rs` — `get_rate` is the fourth and keeps its
signature, below. **The test half is larger than the production half:** `tests/common/mod.rs`'s `seed_price(symbol, …)` is the helper
nearly every pricing test seeds through, and some callers seed a symbol with **no asset row at
all** — `pricing_outage_test`'s deliberately missing ticker. With `asset_id NOT NULL REFERENCES
assets(id)`, **no asset, no price row** becomes a rule, so `seed_price` takes an asset and every
caller changes.

**That test's intent must survive the change.** `pricing_outage_test` seeds a symbol the provider
does not know, to prove an unpriceable asset is not reported as an outage. It becomes an *asset*
whose symbol the provider does not know — not a deleted test and not a test that seeds an asset
only to have the fixture's point disappear.

## 7. Export and restore

**The bundle format does not change.** `prices[]` stays `{ symbol, date, close_price }`,
label-keyed, no `asset_id`, so `v2.json` does not move and no upgrader is owed (G4). Keeping the
label as the bundle's key is what makes this a table change rather than a format change.

**Export** reads `asset_prices` joined to `assets` and emits under each asset's **label**, not its
provider spelling. Two assets in *different* portfolios sharing a label produce one row per date
after dedupe: the bundle's price list is flat and always has been. **The dedupe folds case** —
`AAPL` and `aapl` are one row, not two, and a bundle carrying both would hand `restore` a collision
to settle by whichever row landed first — and the row that survives carries the winning asset's own
spelling.

**Restore** fans one `prices[]` row out to every asset in the portfolios being restored whose label
matches, and to nothing outside them. `uq_assets_portfolio_symbol` makes that well-defined — one
asset per label per portfolio. `fx_rates` is never written by a restore (D4, D5 of the identity
spec).

**Two ordering facts, both load-bearing.** The replace-mode `DELETE FROM assets` in `restore.rs`
cascades into `asset_prices`; assets are inserted after it and prices after that, so the order is
already correct — the cascade clears the portfolio's history and the loop rebuilds it. (Cited by
name on purpose: the line numbers in the first draft of this section had rotted within a month.)

**One behaviour change to state plainly:** the price insert's `ON CONFLICT (symbol, date) DO
NOTHING` becomes `(asset_id, date)`, so **a bundle price whose symbol matches no restored asset is
dropped** rather than stored as an orphan. Pre-split it would have been inserted as a row no asset
claims. Restore becomes portfolio-scoped for prices, which is the ownership model this spec is
introducing, and it is a narrowing worth naming rather than discovering.

**And a second one, larger than the first.** `asset_prices` hangs off the asset `ON DELETE CASCADE`,
so replace mode's `DELETE FROM assets` **deletes every cached close the caller owns** — and only
what the bundle carries is written back. A default export carries no `prices[]` at all (it is
opt-in), so **a routine replace can empty every chart the caller has, silently.** Pre-split this was
impossible: rows were keyed by symbol and survived an asset delete. The code knows and says so —
`restore.rs`'s plan warns about exactly this, and `0009`'s header repeats it — but §7 originally
listed only the narrowing above, and a reader auditing "what does replace destroy" would have
stopped one paragraph short. **The mitigation is a warning string in the restore plan, not a
prevention.**

**`allow_price_restore`'s comment must be rewritten, not kept.** Its justification is that
`historical_prices` has no `owner_id`, so writing it is one tenant writing market data another
reads. Per-asset rows are transitively owned, so the leak is gone and the flag is now about "a
restore writes price history". Leaving the old comment would assert a hazard this change removes.

## 8. Verification

**Tests this change adds:**

- **Backfill**: the plan asked for four cases; **fifteen ship**, because the four named here were
  not the set the rules needed. Beyond them: case-variant agreement and disagreement, which text
  survives a formatting difference, two identical unparseables, one asset's label being another
  asset's provider symbol, a provider symbol alone claiming its rows, a label shaped like a pair
  landing in **both** tables, and the FX agree/disagree pair. **The rule that would have generated
  them is worth stating: one case per row of §5's table, per half.** `price_backfill_test.rs` is
  the checklist; a future row in that table with no case is the same gap in miniature.
- **Restore fan-out**: one bundle price, two portfolios in the bundle, two `asset_prices` rows.
- **Restore narrowing**: a bundle price for a symbol no restored asset holds produces no row.
- **The two-spelling retirement** (G2): after the split, writing a price under the label and then
  under the provider symbol for one asset-date leaves **one** row. This is the property slice 3
  exists to create and it has no analogue today. It landed as `price_uniqueness_test.rs` — the
  primary key rejects a second close for one `(asset_id, date)`, and the pricing layer's upsert
  replaces rather than appends — plus `a_bundle_cannot_double_insert_one_asset_close`. Worth
  recording that the property is now **structural**: `asset_prices` has no symbol column, so there
  is nothing left to spell two ways.
- **Isolation**: `tests/isolation_test.rs` gains an `asset_prices` case. `check_access_gate.sh`
  inspects `src/api_routes` and `src/agent/tools.rs` and neither reaches a price table, so this test
  is the gate that can — the identity spec's §11 records it as owed and this is where it is paid.

**Gates that moved** — past tense on purpose, and cited by name for the reason §7 gives:

- `check_migrations.sh`: lost the `historical_prices` block (its `want`, `want_notnull` and
  `want_pk` lines) and gained the `asset_prices` and `fx_rates` blocks. The header's table and
  column counts moved again. **One step in the plan could not pass as written:** it says
  `want asset_prices asset_id int8`, but `want` compares `information_schema.columns.data_type`,
  which reports `bigint`. The shipped script says `bigint`, and the plan's status block now records
  this as the third step that did not land as written.
- `foreign_keys_test.rs`: moved to the FK and cascade counts §4 records.
- `check_sqlx_cache.sh`: the runtime-SQL residue did **not** move — the price queries are
  `sqlx::query!` macros, so a text change in them is covered by `cargo sqlx prepare`, not by the
  residue. **And the count is pinned**, which this section first got wrong: `tests/sqlx_cache_test.rs`'s
  `REAL_RESIDUE` asserts the number the script prints, so a residue change is a red `cargo test`,
  not a silent print. Anyone converting a runtime query to a macro meets that constant in the same
  commit.
- **`audit_price_keys.sh` is verified by what it now does, not by a parity test.** It applies `0008`
  to a copy, so ten scenarios were run against scratch databases at `0007`: the four agreement cases
  (`100`/`100.0` APPLY, `100`/`120` REFUSE, two identical unparseables APPLY, unparseable-versus-number
  REFUSE), the same two on the FX half, an orphan-plus-near-miss book, a two-owner book, a database
  that already has `0008`, and one already past `0009`. All ten returned the expected verdict and exit
  code; the source was untouched and neither a scratch database nor a dump file survived, including
  under `SIGTERM` mid-restore. **The copy-mismatch guard was proven by mutation** — emptying the copy
  after the restore makes the script refuse to report at all — because a dry run that quietly reports
  on an empty copy is the failure mode this design introduces, and a gate is only as good as the
  mutation that proves it can fail.
- `check_no_symbol_pricing.sh`: **unchanged, and worth re-verifying rather than assuming.** Its
  rule is about the argument at the call; the calls now pass `asset.id` *and* the resolved symbol,
  so the label still cannot appear — but the signatures move underneath it.
- `check_pricing_seam.sh`: unchanged (no new `CurrencyService` construction).

## 9. Deployment and rollback

**Before deploying:** export a bundle **with `?include_prices=1`**, then verify it **restores into a
scratch database with `BACKUP_ALLOW_PRICE_RESTORE` on and shows closes**. The obvious version of
this step — export, "verify it opens" — passes on a bundle that would recover nothing: prices are
opt-in on the way out *and* opt-in on the way in, and a default restore refuses to write them, so a
priceless bundle restores cleanly and returns empty charts. After `0009` the bundle is the only
copy of anything, which makes this the step rather than an advisory.

**Correction (2026-12-08).** The sentence above is imprecise about *which* default fails. A restore
without `apply_prices` answers `200` and writes no closes; the `422` (`PricesDisabled`) fires only
when `apply_prices` is requested, the bundle carries a price section, **and** the server flag is
off. "A default restore refuses" is therefore wrong in the quiet direction, and it is the quiet
direction that loses the charts. The check is: restore a scratch copy with **both**
`apply_prices=1` and `BACKUP_ALLOW_PRICE_RESTORE=1`, and require `prices_inserted` to be non-zero —
a `200` alone proves nothing.

**Then:** run `scripts/audit_price_keys.sh` — which applies `0008` to a copy of the database and
tells you in the migration's own words whether the deploy will boot — read every number it prints,
including the owner count, which is not a price check, and deploy. It needs a role that can
`CREATE DATABASE` (§5), so on a CNPG cluster run it with the admin URL. Two migration files, one
deploy. The app crashloops if a guard raises, with the reason in the log.

**After:** confirm the audit's counts against the live row counts and confirm a chart has data. A
deploy that migrates and boots has not proved the backfill landed.

**Rollback:** drop the database, deploy, reimport the last bundle. There is no other exit — **and it
is an exit only while one user owns portfolios** (§1, D2). The day a second user owns a portfolio,
or a membership table exists, that sentence stops being true and must be rewritten in the same
release that makes it false; issue #103 carries the obligation.

## 10. Risks

- **The drop is irreversible and everything above only makes it unsurprising.** The audit runs
  `0008` on a copy and shows what will happen, the guard refuses a bad backfill, and the bundle is
  the recovery — **a recovery that exists only if the export carried prices and the restore is
  permitted to write them** (§9).
  None of them is a rollback. The orphan count is visible only *before* the drop — after `0009`
  there is nothing left to count, and the migration cannot report it because sqlx swallows notices
  (§5) — so the one irreversible step in this change has a number that must be read once, in
  person, at the right moment.
- **The audit names one conflict per run.** `0008` aborts on the first disagreement, so a book with
  forty bad dates needs forty fix-and-rerun cycles. The old audit listed ten at a time — but the
  only reason it could was that it re-implemented the migration's rule, and that duplication is what
  drifted. The listing was bought back as a *possibility* rather than kept as a duplicate: `0008`
  could aggregate up to N conflicts into one `RAISE`, which would improve the crashloop message
  too. That is an edit to a migration file, so it is a decision and not a cleanup.
- **The backfill trusts that two spellings name one instrument.** G2 asserts it; slice 1b's
  resolver is permitted to get it wrong. The numeric disagreement rule compares only dates where
  **both** spellings have a row, so a mis-resolution whose two spellings have **disjoint** date
  ranges splices into one silent series and `0009` makes it unrecoverable. The clean fix — storing
  the fetched spelling, or the identity row id, on the price row — is a migration, which this slice
  forbids, so this is recorded as an accepted risk rather than closed. B1 in the review report.
- **Duplication.** One instrument in three portfolios stores its closes three times. Price rows
  are the bulk of the database, so this is the cost that grows with portfolio count — and shared
  portfolios (§1, issue #103) raise portfolio count without raising user count, which is the axis
  it grows on. Accepted because a pair has an identity problem rather than a duplication problem
  (D4) and the current deployment will not observe it.
- **A disagreement `RAISE` can block a deploy** until someone looks. The audit exists so that is
  met before deploying rather than in a crashloop. A disagreement is **numeric**: two texts of one
  number are not a disagreement, and the audit says so in the same words the migration will — a
  claim that was false for the audit's pair half until `1ce8276`, which is how the two halves came
  to be checked against each other rather than asserted. The residue of risk is a close that will
  not parse as a number at all — those are compared as text, so one junk row can hold a deploy,
  which is the intended cost of not guessing.
- **FX stays global and unpoliced** (D4). The isolation improvement is for asset closes only, and
  the multi-tenant goal in §1 turns that from a shrug into a live question: whoever writes
  `fx_rates` sets the rate every other tenant's reports convert with. Issue #103 owns it.
- **The test churn is the largest single cost**, and it is where a careless change hides: the
  `seed_price` signature moves under nearly every pricing test, and a "fix" that deletes
  `pricing_outage_test`'s missing-ticker case to make the helper compile would remove the point of
  the test rather than preserve it (§6).
- **`close_price` stays `TEXT`**, so the truncation every reader already tolerates is unchanged
  by this spec — stated because a reader will ask.

## 11. Relationship to the identity spec

This spec implements its D4 and its §13 slice 3, and inherits three obligations it recorded:

1. The backfill joins on `asset_pricing_identity.provider_symbol` **as well as** `upper(symbol)` —
   because prices written after slice 1b are keyed by the provider spelling (§5, D3).
2. FX pair rows stay out of bundles (§7).
3. The restore remap for prices is this spec's work, deferred from D4 (§7).

It also completes what slice 1b started: 1b made one instrument able to hold two histories, and
this table change makes that impossible (§8, G2).

## 12. Out of scope, recorded

- **Renaming an asset — a precondition, not a comfort.** No route writes `symbol` today. The first
  draft said the `asset_id` key "makes it safe" once one exists; post-split the opposite holds
  (§1.3): the closes follow the asset, so a rename silently re-labels one instrument's history as
  another's instead of leaving the visible gap that used to be the warning. **No route may write
  `symbol` until price rows carry provenance** — the fetched spelling, or the identity row id — so
  that a rename is detectable. That is a migration, and it is not this spec's.
- **`stats_engine` valuing a delisted-but-open position at zero** — roadmap entry
  `delisted-open-position-valuation.md`.
- **The pair-prefetch over-refusal** — closed-position spec §11.2.
- **`(isin, exchange)` uniqueness needing `NULLS NOT DISTINCT`** — identity spec D1.
- **`close_price` as `NUMERIC`** — a separate change touching every reader and assertion.
- **Shared portfolios** — [issue #103](https://github.com/javierarrieta/portfolio-prism/issues/103).
  Not deferred by this spec so much as assumed absent: the rollback, the per-user bundle and D4's
  judgement all rest on one owner, so §1 states that as a precondition with a falsifier rather than
  as a fact about the product. The bundle-semantics question it opens (whose bundle restores a
  shared portfolio?) is the one that can eat someone's book.
- **O11** (who runs the migration) — still open in the identity spec's register. **O10** (the import
  endpoint) was answered on this branch by
  `2026-12-05-import-identity-resolution-design.md`; it is listed here only because this section was
  written before that landed.
