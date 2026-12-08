//! The staged-batch lifecycle: validate, persist, hand out a handle, approve, discard.
//!
//! A batch exists so that the write and the decision to write can be separated in time and
//! in credential. The agent stages it with a token; a human approves it with a session
//! cookie; the write happens later, driven by the stored `payload` and not by anything the
//! agent re-sends. That separation is the whole control, so the state lives here and nowhere
//! the model can edit it.
//!
//! `apply` is here too, and it is the reason the rest of the file exists. It is the only
//! function that writes portfolio rows, and it will not do so for a handle a session has
//! not moved to `approved`.
//!
//! Caps come from *Limits* in the design spec and are enforced here, before anything is
//! inserted, rather than discovered by a body limit mid-parse. A batch that is too big is a
//! named error, not a partial row.

use chrono::{DateTime, Duration, NaiveDate, Utc};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;

use crate::agent::protocol::{Proposal, ProposalAsset, Target};
use crate::api_routes::lookup::is_valid_isin;
use crate::db_types::{is_canonical_decimal, MAX_DECIMAL_SCALE};
use crate::models::TxType;
use crate::rate_limit::RequestBudget;
use crate::services::assets::Resolution;
use crate::services::identity::{IdentityResolver, ResolveOutcome, ResolveQuery};
use crate::services::identity_preview::{
    BatchError, BatchResult, ItemOutcome, ItemRequest, ProviderStatus, resolve_batch_budgeted,
};

/// Rows per staged batch. A real batch is 20-40 rows; 500 is a full history for a large
/// portfolio, and it bounds the JSONB row and the preview.
pub const MAX_TRANSACTIONS_PER_BATCH: usize = 500;
/// Assets per staged batch. Twenty is the real largest portfolio; 50 leaves room without
/// letting a malformed payload allocate freely. Unrelated to `backup::detail`'s 50-asset
/// *display* cap — the coincidence is accidental and the two must not be merged.
pub const MAX_ASSETS_PER_BATCH: usize = 50;
/// Pending batches per user, so abandoned imports cannot accumulate rows.
pub const MAX_PENDING_BATCHES_PER_USER: i64 = 5;
/// Portfolios a user may own, which is what bounds a `Target::New` batch: without it an
/// `import` token could create one portfolio per apply, unbounded, and every one of them is
/// a row in every portfolio listing forever after.
///
/// **Ten is an arbitrary number.** It is not derived from a measurement, a spec limit, or a
/// resource ceiling — nothing in the app degrades at eleven. It is a backstop set above any
/// plausible personal portfolio count (the largest real one seen while writing this was two
/// or three) so that a runaway agent is stopped rather than merely slowed, and the honest
/// statement about it is that any number in the same order of magnitude would do. Anyone
/// who legitimately wants more changes the constant; nothing else needs to change with it.
pub const MAX_PORTFOLIOS_PER_USER: i64 = 10;
/// Default lifetime of a staged batch. A human approves in the same sitting or the batch
/// is stale.
pub const DEFAULT_TTL_MINUTES: i64 = 60;
/// The byte budget for one stored preview, enforced by [`stage_with_resolution`].
///
/// **Twenty-four kilobytes, derived, not chosen.** Every field the preview carries is bounded
/// by a `validate` cap — at most [`PREVIEW_ASSETS_SHOWN`] itemised assets, each of bounded
/// symbol, name, ISIN, asset type, currency and decimal strings — **with one exception**:
/// `provider_symbol` is provider output (`services/identity.rs`, `format!("{ticker}{suffix}")`)
/// and `asset_pricing_identity.provider_symbol` is `TEXT` with no `CHECK`, so nothing caps its
/// length. That is accepted, not fixed: real tickers are short, and a length cap on a provider
/// string would be a feature decision rather than a bound. Every other field has a maximum —
/// including one resolution row per asset in the batch, each of bounded size — so the document
/// has a maximum, and the maximum was measured rather than estimated: **22,850 B** for 50
/// assets x 10 transactions with every field at its legal maximum and every row ambiguous.
/// 24 KB is that number plus the envelope the tool result carries it in. The measurement is
/// pinned by `a_batch_whose_rows_are_all_ambiguous_stages_with_a_bounded_preview`.
///
/// **It was 16 KB, and why it moved is the part worth keeping.** The old number was "pi
/// truncates results over 20 KB by removing the middle, with room left for the envelope".
/// The same measurement says the largest legal preview *with no resolution on it at all* is
/// 14,153 B — already 13.6% under the old cap before this slice added a per-asset resolution
/// array, which costs ~6.8 KB at the maximum. The old cap was therefore already close to
/// refusing a legal batch, and the resolution array made that likely rather than
/// theoretical. No value of this constant can hold both properties now, because the largest
/// legal preview is bigger than the client's truncation threshold: either staging refuses a
/// batch `validate` admitted — which §6 forbids — or the client truncates it. The cap moved,
/// because one of those is a guarantee and the other is a display preference.
///
/// So the guard is a **backstop against a future preview field that nothing bounds** — the
/// failure this constant was invented for, and the one it still catches. It is not a
/// client-fit check; [`CLIENT_TRUNCATION_BYTES`] is what the client will fit, and a preview
/// past that says so instead of going quiet.
pub const MAX_PREVIEW_BYTES: usize = 24 * 1024;
/// What the client will actually show: pi removes the middle of a tool result over 20 KB,
/// and the middle of a preview is exactly the part a human needed to read. Kept separate
/// from [`MAX_PREVIEW_BYTES`] now that the two answer different questions. A preview that
/// crosses this line puts a warning **first** in `warnings` — first, because the middle is
/// what gets eaten.
const CLIENT_TRUNCATION_BYTES: usize = 20 * 1024;
/// How many assets the preview lists before switching to a count. Chosen so a
/// maximum-size batch still renders; the cap is what makes the byte budget satisfiable.
const PREVIEW_ASSETS_SHOWN: usize = 25;

/// Every way a proposal's own text can be wrong.
///
/// This is a separate enum from [`StageError`] for one reason, and it is a type-level
/// reason rather than a tidiness one: `apply` re-validates the stored payload, and its
/// error used to carry the whole `StageError` — including `TooManyPending` and `Database`,
/// which are facts about the moment of staging and can never be produced by re-reading a
/// document. That arm existed only to be unreachable. Narrowing the type is what removes
/// it; a comment saying "unreachable" would have gone stale the day someone added a check
/// to `validate` that can actually fail.
///
/// The codes are the ones the design spec lists as authoritative. Each carries a `field`
/// path rather than an id, because the sender needs to know *which* value to fix in the
/// document it still holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidationError {
    BatchTooLarge { what: &'static str, given: usize, max: usize },
    EmptyAsset { field: String },
    NonCanonicalDecimal { field: String, given: String },
    BadDate { field: String, given: String },
    OutOfRange { field: String, rule: &'static str, given: String },
    /// A text field longer than its stated cap. Shares the `out_of_range` code with
    /// [`ValidationError::OutOfRange`] because it is the same answer — a value outside a
    /// rule — and carries the limit as data rather than repeating it in a sentence.
    TooLong { field: String, given: String, max: usize },
}

impl ValidationError {
    pub fn code(&self) -> &'static str {
        match self {
            ValidationError::BatchTooLarge { .. } => "batch_too_large",
            ValidationError::EmptyAsset { .. } => "empty_asset",
            ValidationError::NonCanonicalDecimal { .. } => "non_canonical_decimal",
            ValidationError::BadDate { .. } => "bad_date",
            ValidationError::OutOfRange { .. } | ValidationError::TooLong { .. } => {
                "out_of_range"
            }
        }
    }

    pub fn field(&self) -> Option<&str> {
        match self {
            ValidationError::EmptyAsset { field }
            | ValidationError::NonCanonicalDecimal { field, .. }
            | ValidationError::BadDate { field, .. }
            | ValidationError::OutOfRange { field, .. }
            | ValidationError::TooLong { field, .. } => Some(field),
            ValidationError::BatchTooLarge { .. } => None,
        }
    }
}

/// Why staging a proposal was refused, with the code the agent sees.
///
/// Two layers, and the split is the point: [`ValidationError`] is what the document got
/// wrong, and everything else here is what the world was already full of. `apply` can only
/// ever see the first layer, so [`ApplyError::Rejected`] takes `ValidationError` and cannot
/// name a limit it does not enforce.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StageError {
    /// The document itself was refused. `what: "preview"` arrives here from `stage` rather
    /// than from `validate` — the preview is derived from the document, so it is still a
    /// fact about the document and not about the world.
    Rejected(ValidationError),
    TooManyPending { given: i64, max: i64 },
    TooManyPortfolios { given: i64, max: i64 },
    Database,
}

impl StageError {
    /// The wire code, and the message an agent is told.
    pub fn code(&self) -> &'static str {
        match self {
            StageError::Rejected(e) => e.code(),
            StageError::TooManyPending { .. } => "too_many_pending",
            StageError::TooManyPortfolios { .. } => "too_many_portfolios",
            StageError::Database => "database",
        }
    }

    pub fn field(&self) -> Option<&str> {
        match self {
            StageError::Rejected(e) => e.field(),
            _ => None,
        }
    }

    /// The human- and agent-readable half, alongside [`code`](Self::code).
    ///
    /// This existed only on [`ApplyError`], which left `stage_import` answering with
    /// `format!("{e:?}")` — Rust's Debug shape (`Rejected(NonCanonicalDecimal { field: … })`)
    /// pasted into a JSON string. An agent parsing a wire contract should not have to read a
    /// Rust enum's debug output, and the two halves of this module's error convention should
    /// not be two different shapes. Same rule as `code`: the wording is the message, the
    /// `code` is the contract.
    pub fn message(&self) -> String {
        match self {
            StageError::Rejected(e) => match e {
                ValidationError::BatchTooLarge { what, given, max } => format!(
                    "the batch is too large: {given} {what} where the limit is {max}"
                ),
                ValidationError::EmptyAsset { field } => {
                    format!("{field} is missing or blank")
                }
                ValidationError::NonCanonicalDecimal { field, given } => format!(
                    "{field} is {given:?}: money must be a plain decimal string, no JSON number, no exponent, at most {MAX_DECIMAL_SCALE} decimal places"
                ),
                ValidationError::BadDate { field, given } => {
                    format!("{field} is {given:?}: dates are YYYY-MM-DD")
                }
                ValidationError::OutOfRange { field, rule, given } => {
                    format!("{field} is {given:?}: {rule}")
                }
                ValidationError::TooLong { field, given, max } => format!(
                    "{field} is too long ({given:?}…): the limit is {max} characters"
                ),
            },
            StageError::TooManyPending { given, max } => format!(
                "this user has {given} batches awaiting approval and the limit is {max}; discard one or wait for one to expire"
            ),
            StageError::TooManyPortfolios { given, max } => format!(
                "this user owns {given} portfolios and the limit is {max}; target an existing portfolio instead of creating another"
            ),
            StageError::Database => "the database refused the write".into(),
        }
    }
}

/// True for exactly `YYYY-MM-DD` — ten characters, digits in the right places — and then
/// for a real day in a real month.
///
/// The shape check is not redundant with `parse_from_str`: chrono's `%m` and `%d` accept a
/// single digit, so `"2024-3-1"` parses cleanly and would be stored as a date nothing else
/// in this system writes. "Strict" has to mean the width as well as the order, and a test
/// caught this rather than a reader did.
fn is_calendar_date(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !b[..4].iter().all(u8::is_ascii_digit)
        || !b[5..7].iter().all(u8::is_ascii_digit)
        || !b[8..].iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok()
}

/// Longest accepted portfolio name. A display label, not a document; the cap exists so a
/// 1 MB body cannot hide a portfolio behind a wall of text in the UI's portfolio picker.
const MAX_NAME_LEN: usize = 120;
/// Longest accepted `symbol` and `asset_type`. Both are short identifiers that appear in
/// every listing; neither is a place for prose.
const MAX_IDENTIFIER_LEN: usize = 40;
/// Longest accepted currency code. ISO 4217 is three letters and the app stores nothing
/// longer, but the cap is a bound rather than a validator: a wrong code is refused by the
/// pricing provider at read time, and a 200-character one is refused here.
const MAX_CURRENCY_LEN: usize = 8;

/// A required free-text field: present after trimming, and not absurdly long.
///
/// Both failures reuse an existing wire code rather than minting a new one. A blank is the
/// same shape as an empty asset list (`empty_asset`); a length is a value outside a stated
/// rule (`out_of_range`). The spec's code list is the contract and adding to it unilaterally
/// is how the agent-facing vocabulary stops matching the documentation. The limit itself
/// travels as data on the variant, so the number is stated once, as the constant.
fn text_field(value: &str, field: String, max: usize) -> Result<(), ValidationError> {
    if value.trim().is_empty() {
        return Err(ValidationError::EmptyAsset { field });
    }
    if value.trim().chars().count() > max {
        return Err(ValidationError::TooLong {
            field,
            given: value.chars().take(max + 1).collect(),
            max,
        });
    }
    Ok(())
}

/// Check a proposal completely, before anything is written.
///
/// Deterministic and total: it reports the first problem it finds in document order, with a
/// path. It does not consult the database — that is `stage`'s job — so the same payload
/// always gets the same answer, which is what makes an agent's retry loop converge instead
/// of oscillating.
///
/// The `target` is checked too, not only the rows. `Target::New` becomes a `portfolios` row
/// verbatim, so an empty name or an empty base currency is not a cosmetic defect: a base
/// currency of `""` is a portfolio whose every pricing lookup fails, and it is discovered
/// after a human approved the batch.
pub fn validate(proposal: &Proposal) -> Result<(), ValidationError> {
    match &proposal.target {
        Target::New {
            name,
            base_currency,
        } => {
            text_field(name, "target.name".to_string(), MAX_NAME_LEN)?;
            text_field(base_currency, "target.base_currency".to_string(), MAX_CURRENCY_LEN)?;
        }
        // An existing portfolio is validated by `access.rs` at apply, not here.
        Target::Existing { .. } => {}
    }

    if proposal.assets.is_empty() {
        return Err(ValidationError::EmptyAsset {
            field: "assets".to_string(),
        });
    }
    if proposal.assets.len() > MAX_ASSETS_PER_BATCH {
        return Err(ValidationError::BatchTooLarge {
            what: "assets",
            given: proposal.assets.len(),
            max: MAX_ASSETS_PER_BATCH,
        });
    }

    // One SPLIT per asset per day is a database rule — `uq_split_asset_date`, added by
    // `0001_init.sql` and re-keyed by `0005_split_index_case_insensitive.sql` — and staging
    // has to state it too. A batch that violates it cannot apply: the second write is
    // refused by the index, the flip rolls back with it, and the batch stays `approved` and
    // fails the same way on every retry until it expires. Keyed on the upper-cased symbol
    // because that is what `resolve_asset` matches on, so two entries naming one asset cannot
    // each carry a split for the same day either.
    let mut split_days: std::collections::HashSet<(String, String)> =
        std::collections::HashSet::new();

    let mut total_tx = 0usize;
    for (ai, asset) in proposal.assets.iter().enumerate() {
        if asset.transactions.is_empty() {
            return Err(ValidationError::EmptyAsset {
                field: format!("assets[{ai}].transactions"),
            });
        }
        total_tx += asset.transactions.len();
        if total_tx > MAX_TRANSACTIONS_PER_BATCH {
            return Err(ValidationError::BatchTooLarge {
                what: "transactions",
                given: total_tx,
                max: MAX_TRANSACTIONS_PER_BATCH,
            });
        }

        // Identity fields, checked before the rows: an asset with a blank symbol is an asset
        // nothing can list, merge into, or delete by name, and `asset_service::insert` does
        // not refuse one.
        text_field(
            &asset.symbol,
            format!("assets[{ai}].symbol"),
            MAX_IDENTIFIER_LEN,
        )?;
        text_field(
            &asset.asset_type,
            format!("assets[{ai}].asset_type"),
            MAX_IDENTIFIER_LEN,
        )?;
        if let Some(currency) = &asset.currency {
            text_field(currency, format!("assets[{ai}].currency"), MAX_CURRENCY_LEN)?;
        }
        // Length only, not `text_field`: a blank name is not refused here because `apply`
        // falls back to the symbol for `None`, and turning `Some("")` into a refusal would
        // reject payloads that apply correctly today. An over-long one is the gap: the
        // preview carries it verbatim, and `MAX_NAME_LEN` already bounds a portfolio's name
        // for the same reason — a display label is not a place for prose.
        if let Some(name) = &asset.name
            && name.trim().chars().count() > MAX_NAME_LEN
        {
            return Err(ValidationError::TooLong {
                field: format!("assets[{ai}].name"),
                given: name.chars().take(MAX_NAME_LEN + 1).collect(),
                max: MAX_NAME_LEN,
            });
        }
        // An ISIN that will not validate is refused **here**, not at apply, and this is the
        // finding that makes the difference between a refusal and a trap. `resolve_asset`
        // hands the string to `asset_service::insert`, which answers `IsinInvalid`; that is
        // a `write_refused` *after* a human approved the batch, the transaction rolls back,
        // the batch stays `approved`, and every retry fails the same way until it expires.
        // The preview shows the ISIN (`render_preview`) and says nothing about it being
        // malformed, so the human had no way to see it coming. Staging's rule is that
        // nothing a human approves may be unappliable — the same rule that put the date
        // window and the portfolio cap here.
        //
        // Checked exactly as `insert` will check it: no trim, no pre-uppercase. A rule here
        // that is looser than the one at apply is the same bug wearing a different hat —
        // `insert` upper-cases but does not trim, so a padded ISIN must be refused now too.
        if let Some(isin) = &asset.isin
            && !isin.is_empty()
            && !is_valid_isin(isin)
        {
            return Err(ValidationError::OutOfRange {
                field: format!("assets[{ai}].isin"),
                rule: "an ISIN is 12 characters: two letters, then ten alphanumerics, with a valid check digit",
                given: isin.clone(),
            });
        }

        for (ti, tx) in asset.transactions.iter().enumerate() {
            let base = format!("assets[{ai}].transactions[{ti}]");

            // A calendar date, exactly. Not RFC 3339: a broker statement says the day, and
            // inventing an instant for it is the kind of silent interpretation this module
            // exists to avoid.
            if !is_calendar_date(&tx.date) {
                return Err(ValidationError::BadDate {
                    field: format!("{base}.date"),
                    given: tx.date.clone(),
                });
            }

            // The same window `services::transactions::insert` enforces, checked here as
            // well as there. A real calendar day outside 1900–2100 passes the shape check
            // above, so without this it is discovered at apply — after a human approved it,
            // which is the worst possible moment to find out. Staging's job is to refuse
            // anything that cannot apply; this was a hole in that claim, found by a test
            // that was trying to prove something else.
            if let Ok(day) = NaiveDate::parse_from_str(&tx.date, "%Y-%m-%d") {
                let min = NaiveDate::from_ymd_opt(1900, 1, 1).expect("1900-01-01 exists");
                let max = NaiveDate::from_ymd_opt(2100, 1, 1).expect("2100-01-01 exists");
                if day < min || day > max {
                    return Err(ValidationError::OutOfRange {
                        field: format!("{base}.date"),
                        rule: "between 1900-01-01 and 2100-01-01",
                        given: tx.date.clone(),
                    });
                }
            }

            for (key, value) in [
                ("quantity", &tx.quantity),
                ("price", &tx.price),
                ("fee", &tx.fee),
            ] {
                if !is_canonical_decimal(value) {
                    return Err(ValidationError::NonCanonicalDecimal {
                        field: format!("{base}.{key}"),
                        given: value.clone(),
                    });
                }
            }

            // Sign rules, stated rather than inferred. A zero price is legitimate — a
            // free allotment or a transfer at nil cost is real — but a negative one is not,
            // and a zero *quantity* would make every later per-share figure a division by
            // zero.
            let qty = rust_decimal::Decimal::from_str_exact(&tx.quantity)
                .expect("is_canonical_decimal already accepted this");
            let price = rust_decimal::Decimal::from_str_exact(&tx.price)
                .expect("is_canonical_decimal already accepted this");
            let fee = rust_decimal::Decimal::from_str_exact(&tx.fee)
                .expect("is_canonical_decimal already accepted this");

            if qty <= rust_decimal::Decimal::ZERO {
                return Err(ValidationError::OutOfRange {
                    field: format!("{base}.quantity"),
                    rule: "quantity must be greater than zero",
                    given: tx.quantity.clone(),
                });
            }
            if price < rust_decimal::Decimal::ZERO {
                return Err(ValidationError::OutOfRange {
                    field: format!("{base}.price"),
                    rule: "price must be zero or greater",
                    given: tx.price.clone(),
                });
            }
            if fee < rust_decimal::Decimal::ZERO {
                return Err(ValidationError::OutOfRange {
                    field: format!("{base}.fee"),
                    rule: "fee must be zero or greater",
                    given: tx.fee.clone(),
                });
            }
            // A split is a ratio, and `services::transactions::insert` refuses the same
            // thing at write time. Checked here too so the agent is told at staging rather
            // than after a human has approved it — approving a batch that cannot apply is
            // worse than refusing it now.
            if tx.r#type == TxType::Split && price <= rust_decimal::Decimal::ZERO {
                return Err(ValidationError::OutOfRange {
                    field: format!("{base}.price"),
                    rule: "a SPLIT needs a price greater than zero",
                    given: tx.price.clone(),
                });
            }
            // Checked at staging rather than at apply for the reason on `split_days`: an
            // unappliable batch is worse than a refused one. Reuses `out_of_range` rather
            // than minting a code, same as `text_field` does. `given` carries the symbol and
            // the day because the field path alone cannot say which earlier row this one
            // collided with.
            if tx.r#type == TxType::Split
                && !split_days.insert((asset.symbol.to_uppercase(), tx.date.clone()))
            {
                return Err(ValidationError::OutOfRange {
                    field: format!("{base}.type"),
                    rule: "an asset carries one SPLIT per day; the database enforces it with uq_split_asset_date, so a second split for the same symbol and day can never be written",
                    given: format!("SPLIT for {} on {}", asset.symbol, tx.date),
                });
            }
        }
    }
    Ok(())
}

/// Render what the human will be shown. Stored verbatim and rendered verbatim by the UI, so
/// "what I approved" cannot drift from "what the agent described".
///
/// Bounded by construction, not by truncating a string afterwards: at most
/// [`PREVIEW_ASSETS_SHOWN`] assets are listed and the rest are counted, because a 500-row
/// batch rendered in full would blow the client's budget by deleting the middle of the
/// payload — which is the part a human would have needed to read.
/// The smallest and largest of a set of already-validated decimal strings, as strings.
///
/// `render_preview` used to show a count and nothing else, which meant a human approving a
/// batch was approving "IWDA: 500 transactions" without ever seeing a number with money in
/// it. Ranges rather than a sum: a sum invites the eye to accept an outlier, and the thing
/// worth seeing in a statement you did not write is the extremes — the 9,999,999 share
/// quantity and the 0.0001 price stand out in a range and vanish in a total.
///
/// Returns `None` when there is nothing to compare or nothing parses. Unparseable is skipped
/// rather than panicked on: `validate` has already refused those rows, and a preview helper
/// must not be the place that decides what happens if that ever stops being true.
fn decimal_range<'a>(values: impl Iterator<Item = &'a str>) -> Option<(String, String)> {
    let mut min: Option<rust_decimal::Decimal> = None;
    let mut max: Option<rust_decimal::Decimal> = None;
    for v in values {
        let Ok(d) = rust_decimal::Decimal::from_str_exact(v) else {
            continue;
        };
        min = Some(min.map_or(d, |m| m.min(d)));
        max = Some(max.map_or(d, |m| m.max(d)));
    }
    Some((min?.to_string(), max?.to_string()))
}

/// The money shape of one asset's rows, for the preview.
fn asset_money_range(asset: &ProposalAsset) -> serde_json::Map<String, Value> {
    let mut out = serde_json::Map::new();
    if let Some((min, max)) = decimal_range(asset.transactions.iter().map(|t| t.quantity.as_str()))
    {
        out.insert("quantity_min".into(), json!(min));
        out.insert("quantity_max".into(), json!(max));
    }
    if let Some((min, max)) = decimal_range(asset.transactions.iter().map(|t| t.price.as_str())) {
        out.insert("price_min".into(), json!(min));
        out.insert("price_max".into(), json!(max));
    }
    if let Some((_, max)) = decimal_range(asset.transactions.iter().map(|t| t.fee.as_str())) {
        out.insert("fee_max".into(), json!(max));
    }
    out
}

pub fn render_preview(proposal: &Proposal) -> Value {
    render_preview_with_resolution(proposal, None)
}

/// [`render_preview`]'s document, plus the stage-time resolution when the caller has one.
///
/// The `resolution` array is bounded the same way the asset detail is, but it cannot be
/// shortened: it carries one row per asset in the batch, because `apply` reads it
/// positionally (see [`parse_stored_resolution`]). What keeps it small is what each row
/// leaves out — an ambiguous row carries a *count* of its listings, never the listings
/// themselves. [`MAX_PREVIEW_BYTES`] has the measured maximum of the whole document and what
/// happens when a batch crosses what the client will show.
fn render_preview_with_resolution(
    proposal: &Proposal,
    resolution: Option<&BatchResult>,
) -> Value {
    let total_tx: usize = proposal.assets.iter().map(|a| a.transactions.len()).sum();

    let shown: Vec<Value> = proposal
        .assets
        .iter()
        .take(PREVIEW_ASSETS_SHOWN)
        .map(|a| {
            json!({
                "symbol": a.symbol,
                "name": a.name,
                "isin": a.isin,
                "asset_type": a.asset_type,
                "currency": a.currency,
                // The assumption, surfaced. A missing currency defaults to the portfolio's
                // base currency at apply time; the browser importer hardcoded USD instead
                // and that is wrong for a EUR statement.
                "currency_assumed": a.currency.is_none(),
                "transactions": a.transactions.len(),
                // The money, as ranges. A count is not an approval: without these four
                // fields the human sees how many rows land and never sees a price.
                // Deliberately not a plausibility check — `validate` documents that a zero
                // price is legitimate (a free allotment, a transfer at nil cost), so the
                // preview's job is to show the extremes and let the reader judge them.
                "money": Value::Object(asset_money_range(a)),
                "first_date": a.transactions.first().map(|t| t.date.clone()),
                "last_date": a.transactions.last().map(|t| t.date.clone()),
            })
        })
        .collect();

    let mut warnings: Vec<String> = Vec::new();
    if proposal.assets.iter().any(|a| a.currency.is_none()) {
        warnings.push(
            "one or more assets carry no currency and will take the portfolio's base currency"
                .to_string(),
        );
    }
    if proposal.assets.len() > PREVIEW_ASSETS_SHOWN {
        // Truthful, and nothing more. This used to promise that "the remainder are listed by
        // symbol only in the full view" — and there is no full view. `get_batch` and
        // `get_staged` both serve this stored preview and nothing else, so the sentence
        // pointed a human at a screen that does not exist while the assets past the cap went
        // unlisted. An approval has to be an approval of what was shown, so what is shown
        // says exactly what is missing rather than implying it is one click away.
        warnings.push(format!(
            "showing {} of {} assets: the other {} are NOT shown here and will still be written, so approve this batch only if the totals and the counts above are acceptable without reading every asset",
            PREVIEW_ASSETS_SHOWN,
            proposal.assets.len(),
            proposal.assets.len() - PREVIEW_ASSETS_SHOWN
        ));
    }

    let target = match &proposal.target {
        Target::New {
            name,
            base_currency,
        } => json!({"kind": "new", "name": name, "base_currency": base_currency}),
        Target::Existing { portfolio_id } => json!({"kind": "existing", "portfolio_id": portfolio_id}),
    };

    // Across **every** asset, not the shown ones. Past the 25-asset cap the per-asset detail
    // is genuinely missing — the warning above says so — but the extremes are not, so the
    // worst row in a 60-asset batch is still in front of the person approving it.
    let all = proposal.assets.iter().flat_map(|a| a.transactions.iter());
    let mut money = serde_json::Map::new();
    if let Some((min, max)) = decimal_range(all.clone().map(|t| t.quantity.as_str())) {
        money.insert("quantity_min".into(), json!(min));
        money.insert("quantity_max".into(), json!(max));
    }
    if let Some((min, max)) = decimal_range(all.clone().map(|t| t.price.as_str())) {
        money.insert("price_min".into(), json!(min));
        money.insert("price_max".into(), json!(max));
    }
    if let Some((_, max)) = decimal_range(all.map(|t| t.fee.as_str())) {
        money.insert("fee_max".into(), json!(max));
    }

    let mut preview = json!({
        "target": target,
        "assets": shown,
        "totals": {"assets": proposal.assets.len(), "transactions": total_tx, "money": Value::Object(money)},
        "warnings": warnings,
    });

    if let Some(batch) = resolution {
        // What each row resolved to, in the preview rather than after the approval: the
        // reviewer must see what the importer sees (§6). Per item, because a provider that
        // failed on three rows did not fail on the other fifty-seven.
        preview["resolution"] = serde_json::json!(batch.items.iter().map(|r| serde_json::json!({
            "client_ref": r.client_ref,
            "kind": kind_of(&r.outcome),
            "provider_symbol": provider_symbol_of(&r.outcome),
            "rule": rule_of(&r.outcome),
            "candidate_count": candidate_count_of(&r.outcome),
        })).collect::<Vec<_>>());
        preview["resolution_summary"] = serde_json::json!({
            "resolved": batch.resolved,
            "unverified": batch.unverified,
            "provider_status": status_str(batch.provider_status),
        });
    }

    // Say it out loud rather than let the client cut the document quietly. A preview past
    // the client's threshold comes back with its middle removed, and a human who does not
    // know that reads a short list of assets as the whole batch. The warning is inserted
    // first for exactly that reason: the middle is what disappears, and a warning appended
    // after a 20 KB document is in the part that may not survive the trip.
    let preview_size = serde_json::to_string(&preview)
        .map(|s| s.len())
        .unwrap_or(usize::MAX);
    if preview_size > CLIENT_TRUNCATION_BYTES
        && let Some(warnings) = preview["warnings"].as_array_mut()
    {
        warnings.insert(
            0,
            json!("this preview is larger than the 20 KB at which a client truncates the middle of a result: the totals and the resolution_summary are the parts to approve on, because the per-asset list above may be cut off"),
        );
    }

    preview
}

/// The wire word for one [`ItemOutcome`], the vocabulary §4.1 gives the preview.
fn kind_of(outcome: &ItemOutcome) -> &'static str {
    match outcome {
        ItemOutcome::Resolved { .. } => "resolved",
        ItemOutcome::Ambiguous { .. } => "ambiguous",
        ItemOutcome::NoUniversalId => "no_universal_id",
        ItemOutcome::UnknownSymbol => "unknown_symbol",
        ItemOutcome::ProviderDown => "provider_down",
        ItemOutcome::RateLimited { .. } => "rate_limited",
    }
}

/// The provider's spelling of the listing, present only when a row resolved.
fn provider_symbol_of(outcome: &ItemOutcome) -> Option<&str> {
    match outcome {
        ItemOutcome::Resolved { provider_symbol, .. } => Some(provider_symbol),
        _ => None,
    }
}

/// The rule that produced the answer, present only when a row resolved.
fn rule_of(outcome: &ItemOutcome) -> Option<&'static str> {
    match outcome {
        ItemOutcome::Resolved { rule, .. } => Some(rule),
        _ => None,
    }
}

/// How many listings an ambiguous row has to choose between — a count, never the list.
///
/// The list is what this preview used to write, and it is what made staging able to refuse a
/// batch: nothing caps how many listings one ISIN can come back with (`lookup.rs` documents
/// one ISIN returning 179), and the array carries one row per asset in the batch, so the
/// product was unbounded against [`MAX_PREVIEW_BYTES`]. A count is bounded by the same
/// `usize` the row already carries. What the preview has to say about an ambiguous row is
/// "a human must choose, and there are N to choose from"; the list itself is one call to
/// `POST /api/assets/resolve-identity`, which is where the CSV picker gets its own.
fn candidate_count_of(outcome: &ItemOutcome) -> Option<usize> {
    match outcome {
        ItemOutcome::Ambiguous { candidates } => Some(candidates.len()),
        _ => None,
    }
}

/// The provider's aggregate state for the whole batch, in the preview's vocabulary.
fn status_str(status: ProviderStatus) -> &'static str {
    match status {
        ProviderStatus::Ok => "ok",
        ProviderStatus::RateLimited => "rate_limited",
        ProviderStatus::Down => "down",
    }
}

/// A batch that has been persisted and can be approved.
#[derive(Debug, Clone)]
pub struct Staged {
    pub id: i64,
    pub handle: String,
    pub preview: Value,
    pub expires_at: DateTime<Utc>,
    /// True when the stored preview is past [`CLIENT_TRUNCATION_BYTES`], so a caller that
    /// can warn in its own shape can do it without re-measuring the document. The preview
    /// carries the same disclosure as its first warning; this is the machine-readable twin.
    pub over_client_budget: bool,
}

/// What a listing shows. No payload, no preview: the list is a menu, and the detail route
/// is where the bytes are.
#[derive(Debug, Clone)]
pub struct BatchSummary {
    pub handle: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub approved_at: Option<DateTime<Utc>>,
    pub applied_at: Option<DateTime<Utc>>,
    pub asset_count: i64,
    pub transaction_count: i64,
}

/// 32 random bytes, hex. Not the row id: a sequential handle is enumerable and leaks how
/// many imports have happened, and this string is the only thing identifying a batch that
/// leaves the server.
fn new_handle() -> Result<String, StageError> {
    let rng = SystemRandom::new();
    let mut buf = [0u8; 32];
    rng.fill(&mut buf)
        .map_err(|_| StageError::Database)?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// Persist a proposal as a batch awaiting approval, with no resolution supplied.
///
/// [`stage_with_resolution`] with `None` — kept as a one-line wrapper so every caller that
/// stages without asking a provider (and every test of that path) keeps its shape.
pub async fn stage(
    pool: &PgPool,
    user_id: i64,
    proposal: &Proposal,
    ttl_minutes: i64,
) -> Result<Staged, StageError> {
    stage_with_resolution(pool, user_id, proposal, ttl_minutes, None).await
}

/// Ask the identity question a staged batch carries, in the order the two guarantees below
/// require, and answer `None` whenever there is no resolution to record.
///
/// `None` is never a refusal. §6 says staging still stages when the provider is down, and
/// the same holds when the process's provider budget is spent or the identity table cannot
/// be read: the rows say `unverified`, a human approves what they can see, and `apply`
/// re-asks what is still unknown. An importer whose preview budget is exhausted must not
/// have its import failed on its behalf.
///
/// Two guarantees, and the ordering is the whole of both:
///
/// 1. **A proposal that will be refused spends zero provider requests.** `validate` runs
///    first. `stage_with_resolution` refuses the same proposal a moment later anyway, so
///    resolving first only pays for a batch that never exists — and nothing throttles that:
///    `MAX_PENDING_BATCHES_PER_USER` counts live batches, and a refused proposal creates
///    none, so an authenticated caller could otherwise post a guaranteed-refused proposal
///    as often as it liked and spend five anonymous provider requests each time.
/// 2. **The spend is charged to the process's one budget.** The same [`RequestBudget`] the
///    resolve endpoint charges (`lib.rs` manages exactly one), so the endpoint's per-minute
///    allowance and this pre-pass's cannot together exceed what the provider's anonymous
///    ceiling actually is. A second instance would defeat that ceiling and must not be
///    created for the sake of this call.
pub async fn stage_resolution(
    pool: &PgPool,
    user_id: i64,
    proposal: &Proposal,
    resolver: &dyn IdentityResolver,
    budget: &RequestBudget,
) -> Option<BatchResult> {
    // Guarantee 1. The result is discarded on purpose: `stage_with_resolution` is the
    // authority on the document and will produce the refusal, in its own words, with the
    // path to the offending field. This call exists only to decide whether to ask a
    // provider at all.
    if validate(proposal).is_err() {
        return None;
    }

    // The proposal carries no venue, so every item asks with an empty exchange —
    // `normalise_mic` treats empty as "no venue".
    let items: Vec<ItemRequest> = proposal
        .assets
        .iter()
        .map(|a| ItemRequest {
            client_ref: a.symbol.clone(),
            isin: a.isin.clone().unwrap_or_default(),
            exchange: String::new(),
        })
        .collect();

    // Guarantee 2: the charge is taken inside the shared resolver, after validation and
    // dedupe, so it names what the provider is actually asked for. One budget, one rule —
    // the endpoint and this pre-pass cannot together exceed the provider's ceiling.
    match resolve_batch_budgeted(pool, resolver, &items, Some((budget, user_id))).await {
        Ok(batch) => Some(batch),
        // A database read failure is not a reason to refuse the batch the database is
        // otherwise about to write: fall back to no resolution, exactly as a caller that
        // supplied no resolver would. The other two arms are now provably unreachable,
        // which is more than the caller that used to make this call could claim: `validate`
        // has accepted the proposal by here, so it bounds the batch to
        // `MAX_ASSETS_PER_BATCH` (50) assets, one item each, below `MAX_ITEMS` (100), and
        // every item is built with an empty exchange, which normalises to `None` instead of
        // failing. They degrade rather than panic anyway, because a provider that could not
        // be asked is not a batch that cannot be written.
        Err(BatchError::Database)
        | Err(BatchError::TooManyItems { .. })
        | Err(BatchError::InvalidExchange { .. })
        | Err(BatchError::Budget { .. }) => None,
    }
}

/// Persist a proposal as a batch awaiting approval, carrying the resolution the caller
/// computed before it arrived here.
///
/// One transaction, doing four things: refuse if the document is wrong, refuse if the user
/// already has too many pending batches or too many portfolios, sweep the ones that have
/// expired, and insert. The sweep is in the same transaction as the insert on purpose —
/// there is no scheduled job in this design, so "when does an abandoned batch go away" has
/// to be answered by something, and the honest answer is "the next time this user stages".
/// A user who never stages again keeps their rows; that is stated in the spec rather than
/// papered over.
///
/// `resolution` is the stage-time identity pre-pass's output, already rendered into the
/// preview by the caller's provider. It is an `Option` because the caller may have none to
/// offer — a provider outage at stage time, or an identity table this request could not
/// read — and its absence is never a reason to refuse the batch: a batch that cannot be
/// staged because the provider is down is the outage the import column (§7) exists to
/// prevent. `None` therefore means "no resolution to record", not "resolution failed".
pub async fn stage_with_resolution(
    pool: &PgPool,
    user_id: i64,
    proposal: &Proposal,
    ttl_minutes: i64,
    resolution: Option<&BatchResult>,
) -> Result<Staged, StageError> {
    validate(proposal).map_err(StageError::Rejected)?;

    // Checked here as well as at apply, for the same reason the date window is: a batch that
    // cannot apply should be refused before a human is asked to approve it, not after.
    // `apply` re-checks inside its transaction, because the count can move in between.
    if matches!(proposal.target, Target::New { .. }) {
        let (portfolios,): (i64,) = sqlx::query_as(
            "SELECT count(*) FROM portfolios WHERE owner_id = $1",
        )
        .bind(user_id)
        .fetch_one(pool)
        .await
        .map_err(|_| StageError::Database)?;
        if portfolios >= MAX_PORTFOLIOS_PER_USER {
            return Err(StageError::TooManyPortfolios {
                given: portfolios,
                max: MAX_PORTFOLIOS_PER_USER,
            });
        }
    }

    let payload = serde_json::to_value(proposal).map_err(|_| StageError::Database)?;
    let preview = render_preview_with_resolution(proposal, resolution);
    let preview_bytes = serde_json::to_string(&preview).map_err(|_| StageError::Database)?;
    if preview_bytes.len() > MAX_PREVIEW_BYTES {
        // A backstop, not a load-bearing check. Every field the preview carries is bounded
        // by `validate` — which ran above, before anything was asked of a provider — except
        // `provider_symbol`, which the provider writes and nothing length-caps; see
        // [`MAX_PREVIEW_BYTES`] for why that is accepted. The maximum the bounded fields
        // produce was measured at 22,850 B against this 24 KB cap, and
        // [`MAX_PREVIEW_BYTES`] also says why the cap is no longer the client's own threshold.
        // So this arm cannot be reached by a proposal `validate` admits. It stays a refusal rather
        // than an assertion because the day a preview field is added that nothing bounds, the batch
        // that carries it is one a human should not be asked to approve on a truncated preview.
        return Err(StageError::Rejected(ValidationError::BatchTooLarge {
            what: "preview",
            given: preview_bytes.len(),
            max: MAX_PREVIEW_BYTES,
        }));
    }

    let mut tx = pool.begin().await.map_err(|_| StageError::Database)?;

    // Serialise this user's stages against each other. The cap below is a count-then-insert,
    // and two concurrent `stage_import` calls both reading four pending would both insert and
    // leave six. A row lock cannot help — the rows being counted are not the rows being
    // written — so the lock is on the user, and `xact` so it is released by the commit below
    // rather than by anything that has to remember to unlock.
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(user_id)
        .execute(&mut *tx)
        .await
        .map_err(|_| StageError::Database)?;

    // Sweep first, then count. In the other order five expired batches would refuse a new
    // one: the cap would be measuring rows that are already dead, and a user whose batches
    // had all timed out could never stage again without discarding by hand. The spec puts
    // the sweep in the same transaction as the insert and leaves the order inside it to
    // whoever writes the code; this is the order that makes the cap mean "live batches".
    sqlx::query(
        "DELETE FROM agent_staged_batch
         WHERE user_id = $1 AND status IN ('staged', 'approved') AND expires_at < now()",
    )
    .bind(user_id)
    .execute(&mut *tx)
    .await
    .map_err(|_| StageError::Database)?;

    let (pending,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM agent_staged_batch
         WHERE user_id = $1 AND status IN ('staged', 'approved')",
    )
    .bind(user_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| StageError::Database)?;

    if pending >= MAX_PENDING_BATCHES_PER_USER {
        return Err(StageError::TooManyPending {
            given: pending,
            max: MAX_PENDING_BATCHES_PER_USER,
        });
    }

    let handle = new_handle()?;
    let expires_at = Utc::now() + Duration::minutes(ttl_minutes);

    let row: (i64, DateTime<Utc>) = sqlx::query_as(
        "INSERT INTO agent_staged_batch (handle, user_id, payload, preview, status, expires_at)
         VALUES ($1, $2, $3, $4, 'staged', $5)
         RETURNING id, expires_at",
    )
    .bind(&handle)
    .bind(user_id)
    .bind(&payload)
    .bind(&preview)
    .bind(expires_at)
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| StageError::Database)?;

    tx.commit().await.map_err(|_| StageError::Database)?;

    Ok(Staged {
        id: row.0,
        handle,
        preview,
        expires_at: row.1,
        over_client_budget: preview_bytes.len() > CLIENT_TRUNCATION_BYTES,
    })
}

/// Move `staged -> approved`. This is the human act.
///
/// A conditional update, so the state check and the write are one statement: two tabs
/// approving the same batch cannot both succeed, and the second sees `already_applied`
/// rather than a second `approved_at`.
///
/// Expiry is part of the same predicate, not a later discovery. `apply` refuses an expired
/// batch, so approving one is a promise that cannot be kept: the human is told "approved, an
/// agent may now apply this batch", the agent is told `expired`, and nothing explains the
/// contradiction except a timestamp in a table. Refusing here is the honest answer, and it
/// is the same answer the panel already gives by rendering `expired`.
///
/// Returns `Err(false)` meaning "not in a state that can be approved" — the caller turns
/// that into `not_approved` or `already_applied` by reading the row, because the distinction
/// is for the human's benefit and the update deliberately does not encode it.
pub async fn approve(
    pool: &PgPool,
    user_id: i64,
    handle: &str,
) -> Result<bool, StageError> {
    let updated: Option<(i64,)> = sqlx::query_as(
        "UPDATE agent_staged_batch
            SET status = 'approved', approved_at = now(), approved_by = $3
          WHERE handle = $1 AND user_id = $2 AND status = 'staged' AND expires_at > now()
          RETURNING id",
    )
    .bind(handle)
    .bind(user_id)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| StageError::Database)?;

    Ok(updated.is_some())
}

/// Discard a batch without writing anything. No approval is required to *not* do something.
pub async fn discard(pool: &PgPool, user_id: i64, handle: &str) -> Result<bool, StageError> {
    let updated: Option<(i64,)> = sqlx::query_as(
        "UPDATE agent_staged_batch
            SET status = 'discarded'
          WHERE handle = $1 AND user_id = $2 AND status IN ('staged', 'approved')
          RETURNING id",
    )
    .bind(handle)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| StageError::Database)?;

    Ok(updated.is_some())
}

/// The stored preview, for the detail route and for `get_staged`.
///
/// `user_id` is in the predicate, not checked afterwards: a handle that is not yours and a
/// handle that does not exist must be indistinguishable, or the endpoint is an existence
/// oracle over a namespace the agent chose.
pub async fn preview_of(
    pool: &PgPool,
    user_id: i64,
    handle: &str,
) -> Result<Option<(String, Value, DateTime<Utc>)>, StageError> {
    let row = sqlx::query_as!(
        BatchDetail,
        "SELECT status, preview, expires_at FROM agent_staged_batch
         WHERE handle = $1 AND user_id = $2",
        handle,
        user_id
    )
    .fetch_optional(pool)
    .await
    .map_err(|_| StageError::Database)?;

    Ok(row.map(|r| (r.status, r.preview, r.expires_at)))
}

/// The user's batches, newest first, with counts so the list is a menu and not a tease.
///
/// Both `::bigint` casts in the query are load-bearing. `jsonb_array_length` answers `int4`,
/// and sqlx compares declared widths when it decodes, so an `i64` field against it fails at
/// run time with INT8-is-not-compatible-with-INT4 — the first time the route is called, not
/// at compile time. The cast is the fix; a `i32` field would be the wrong fix, because the
/// sum over the elements is `int8` and would then fail the other way.
///
/// The counts come from the stored `payload`, not from a re-read of the proposal: the number
/// a human sees next to a batch is the number that was staged, and recomputing it from live
/// rows would let a portfolio's contents change what a historical batch claims to contain.
pub async fn list(pool: &PgPool, user_id: i64) -> Result<Vec<BatchSummary>, StageError> {
    let rows = sqlx::query_as!(
        SummaryRow,
        "SELECT handle, status, created_at, expires_at, approved_at, applied_at,
                jsonb_array_length(payload -> 'assets')::bigint AS \"asset_count!\",
                COALESCE((
                    SELECT sum(jsonb_array_length(a -> 'transactions'))
                      FROM jsonb_array_elements(payload -> 'assets') AS a
                ), 0)::bigint AS \"transaction_count!\"
           FROM agent_staged_batch
          WHERE user_id = $1
          ORDER BY created_at DESC",
        user_id
    )
    .fetch_all(pool)
    .await
    .map_err(|_| StageError::Database)?;

    Ok(rows
        .into_iter()
        .map(|r| BatchSummary {
            handle: r.handle,
            status: r.status,
            created_at: r.created_at,
            expires_at: r.expires_at,
            approved_at: r.approved_at,
            applied_at: r.applied_at,
            asset_count: r.asset_count,
            transaction_count: r.transaction_count,
        })
        .collect())
}

struct BatchDetail {
    status: String,
    preview: Value,
    expires_at: DateTime<Utc>,
}

struct SummaryRow {
    handle: String,
    status: String,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    approved_at: Option<DateTime<Utc>>,
    applied_at: Option<DateTime<Utc>>,
    asset_count: i64,
    transaction_count: i64,
}

use crate::access::{require as require_portfolio, Access};
use crate::services::assets as asset_service;
use crate::services::error::WriteError;
use crate::services::transactions as tx_service;
use crate::schemas::{AssetCreate, TransactionCreate};
use rust_decimal::Decimal;

/// Why an apply was refused, before it wrote anything.
///
/// Named after the cause, like [`WriteError`], because the caller is an agent reading a
/// machine-readable code rather than a person reading a sentence. The codes are the ones
/// the design spec fixes; inventing a new one here means the spec's list stops being the
/// contract.
#[derive(Debug)]
pub enum ApplyError {
    /// No batch with this handle belongs to this user. Same answer as "no such handle"
    /// from every other route, because a handle another user holds must not be
    /// distinguishable from one that never existed.
    NotFound,
    /// Still `staged`: no session has approved it. This is the gate working, not an error
    /// in the ordinary sense, and the agent is expected to see it and go ask.
    NotApproved,
    /// `approved`, but past `expires_at`. Approval does not last forever, and an approval
    /// the human has not looked at in an hour is not consent to a write now.
    Expired,
    /// Already `applied`. Distinct from `NotApproved` on purpose: "nobody approved that"
    /// and "you already wrote that" are different things for an agent to do about.
    AlreadyApplied,
    /// `target.existing` named a portfolio that is gone, or is not this user's. Re-checked
    /// at apply because the portfolio could have been deleted between stage and apply.
    PortfolioNotFound,
    /// `target.new` would be one portfolio too many. Checked at staging and again here, in
    /// the transaction that creates it.
    TooManyPortfolios { given: i64, max: i64 },
    /// The stored proposal no longer validates. It did at staging, so this means the world
    /// moved — a symbol now collides, a date fell out of range — and not that the agent
    /// sent something bad.
    ///
    /// Carries [`ValidationError`] and not [`StageError`], which is what removes the arm that
    /// used to sit here believing `apply` could answer `too_many_pending` or `database`
    /// because a re-validation could. It could not: those are facts about the moment of
    /// staging, and `apply` re-reads a document, not the world.
    Rejected(ValidationError),
    /// A row write was refused by the same seam the HTTP routes use.
    Refused(WriteError),
    Database,
}

impl ApplyError {
    pub fn code(&self) -> &'static str {
        match self {
            ApplyError::NotFound => "stale_handle",
            ApplyError::NotApproved => "not_approved",
            ApplyError::Expired => "expired",
            ApplyError::AlreadyApplied => "already_applied",
            ApplyError::PortfolioNotFound => "portfolio_not_found",
            ApplyError::TooManyPortfolios { .. } => "too_many_portfolios",
            ApplyError::Rejected(e) => e.code(),
            ApplyError::Refused(_) => "write_refused",
            ApplyError::Database => "database",
        }
    }

    /// The human-readable half, for a tool response body.
    pub fn message(&self) -> String {
        match self {
            ApplyError::NotFound => "no staged batch with that handle".into(),
            ApplyError::NotApproved => {
                "the batch has not been approved by a session; ask a human to approve it"
                    .into()
            }
            ApplyError::Expired => "the approval has expired".into(),
            ApplyError::AlreadyApplied => "this batch has already been applied".into(),
            ApplyError::PortfolioNotFound => "the target portfolio no longer exists".into(),
            ApplyError::TooManyPortfolios { given, max } => format!(
                "this user owns {given} portfolios and the limit is {max}; merge into an existing portfolio instead of creating another"
            ),
            ApplyError::Rejected(e) => format!("the stored proposal no longer validates: {}", e.code()),
            ApplyError::Refused(w) => format!("a row was refused: {:?}", w),
            ApplyError::Database => "the database refused the write".into(),
        }
    }
}

/// What a successful apply produced.
#[derive(Debug)]
pub struct Applied {
    pub portfolio_id: i64,
    pub asset_ids: Vec<i64>,
    pub transaction_count: i64,
    /// Rows the proposal contained beyond what the stored rows already cover, and so were
    /// skipped — see [`apply`] for the counting rule.
    ///
    /// Reported rather than silent. An agent that staged 40 rows and gets back 37 has to be
    /// told three were skipped, or it will conclude the import lost rows — and "the import
    /// silently dropped rows" is the failure this whole interface is trying not to be.
    pub skipped_duplicates: i64,
}

/// The identity of a transaction row, for duplicate matching.
///
/// `Decimal` equality, never string equality: `1.5` and `1.50` are the same cost basis and a
/// string comparison would import both. `fee` is included, which is *stricter* than the
/// browser importer (whose in-memory key also includes `fee`, but which never compares
/// against stored rows at all).
///
/// The key is matched by **count**, not set membership: a batch that stages N rows with one
/// key writes `max(0, N - stored)` of them, where `stored` is how many rows the database
/// already holds under that key. Set membership would be wrong here — real broker statements
/// contain fills identical across all five fields (Degiro splits one order into several
/// fills on one day at one price, and per-fill fees can round to the same amount), and a
/// set would make the second identical fill unimportable forever (#83). Counting keeps the
/// double-import guard — re-staging the same statement still writes nothing — but it is a
/// **budget per key**, not an identity test: it cannot tell a re-staged statement from a
/// second statement that happens to carry the same five fields. Two orders, each split into
/// fills on one day at one price with per-fill fees rounding alike, share a key, so 5 fills
/// staged against 3 stored add 2 and report 3 skipped when those 3 were not in fact already
/// there. That is strictly better than the set, which dropped all 5, and it is the ceiling of
/// content-keyed dedup: the way past it is an external fill id on the row, not a cleverer
/// map (`docs/roadmap/external-fill-id.md`).
///
/// The `fee` stored for a `SPLIT` is always zero — `services::transactions::insert`
/// discards it, because a split is a ratio and a per-share fee is meaningless. The key is
/// built from the value that will actually be stored, not from the value the agent sent;
/// keying on the sent value would make every staged split look unlike the row it created
/// and re-import on the second run.
#[derive(PartialEq, Eq, Hash)]
struct DupKey {
    date: String,
    tx_type: String,
    quantity: Decimal,
    price: Decimal,
    fee: Decimal,
}

fn dup_key(date: &str, tx_type: TxType, quantity: &str, price: &str, fee: &str) -> Option<DupKey> {
    let quantity = Decimal::from_str_exact(quantity).ok()?;
    let price = Decimal::from_str_exact(price).ok()?;
    let fee = if tx_type == TxType::Split {
        Decimal::ZERO
    } else {
        Decimal::from_str_exact(fee).ok()?
    };
    Some(DupKey {
        date: date.to_string(),
        tx_type: tx_type.as_str().to_string(),
        quantity,
        price,
        fee,
    })
}

/// [`apply_with_resolver`] with nothing to resolve, so every asset it creates is stored
/// identity-less and priced by its label.
///
/// This is a test entry point, not a production one. The tests call it in about thirty
/// places and none of them has a provider to ask, so keeping the three-argument shape is
/// what keeps those call sites focused on what they are actually asserting. Every
/// production caller — today that is `agent::tools::apply_staged` — goes through
/// [`apply_with_resolver`], because the whole point of the seam is a resolver obtained
/// *before* the transaction opens.
pub async fn apply(pool: &PgPool, user_id: i64, handle: &str) -> Result<Applied, ApplyError> {
    apply_with_resolver(pool, user_id, handle, &NoopResolver, None).await
}

/// A resolver that knows nothing, for [`apply`]'s callers.
///
/// Not `offline_identity_resolver()`: that one is `#[cfg(debug_assertions)]`, because a
/// test double must not be reachable from a release build, while this one has to exist in
/// every build that compiles `apply`. It answers `ProviderDown` for every ISIN, which is
/// precisely "nothing was resolved" — the state a write has to survive (§7's import
/// column).
struct NoopResolver;

#[async_trait::async_trait]
impl IdentityResolver for NoopResolver {
    async fn resolve_many(&self, batch: &[ResolveQuery<'_>]) -> Vec<ResolveOutcome> {
        vec![ResolveOutcome::ProviderDown; batch.len()]
    }

    fn provider(&self) -> &'static str {
        // Never written anywhere: `pre_resolve` only builds a `Resolution` from a
        // `Resolved` outcome, which this resolver cannot produce. Named rather than
        // invented so that a future bug reaching it writes a provider the schema's CHECK
        // accepts and a human can read.
        "openfigi"
    }
}

/// Write an approved batch, once.
///
/// Three properties this has to hold at the same time, and the ordering below is the whole
/// argument:
///
/// 1. **Only an approved, unexpired handle writes.** Checked against the row, not against
///    anything the caller claims.
/// 2. **Exactly once.** The flip `approved -> applied` is a conditional `UPDATE` *inside*
///    the same transaction as the writes, so a second concurrent apply either waits on the
///    row lock and then sees `applied`, or matches zero rows and is refused.
/// 3. **All or nothing.** One Postgres transaction covers the portfolio, every asset and
///    every row. A batch that fails halfway leaves nothing behind.
///
/// Property 3 has a consequence worth stating because it looks like a bug and is not: if a
/// write fails, the flip rolls back with it, so the batch is still `approved` and can be
/// retried. A batch consumed by a failed apply would be a batch nobody can recover — the
/// human approved it, nothing was written, and the only way forward is to start over. The
/// flip is a claim on the batch, not a burn of it.
///
/// Re-validation happens after the flip and before the writes, inside the transaction: the
/// target portfolio may have been deleted between stage and apply, and a symbol may have
/// been taken by hand in the meantime.
///
/// Identity is resolved by a **pre-pass** before the transaction opens, and that pass is
/// advisory: a miss there means an asset is written identity-less, never that the apply
/// fails. It has to happen outside the transaction because this function holds a `FOR
/// UPDATE` row lock, a per-user advisory lock and one of five pooled connections for its
/// whole duration — N HTTP calls in there is how a long import turns into a 503 for
/// everybody else.
///
/// It runs *after* the portfolio check below, so an apply that is going to be refused for
/// access spends no provider quota. The batch's own status is only knowable inside the
/// transaction, so a batch that is expired, unapproved or already applied still pays for its
/// resolutions before it is refused; that residual cost is accepted rather than paid for by
/// duplicating the status rule outside the transaction that enforces it.
pub async fn apply_with_resolver(
    pool: &PgPool,
    user_id: i64,
    handle: &str,
    resolver: &dyn IdentityResolver,
    budget: Option<&crate::rate_limit::RequestBudget>,
) -> Result<Applied, ApplyError> {
    // The caller-supplied portfolio id goes through `access.rs` like every other id in
    // this application, before the transaction opens. It is checked a second time inside
    // the transaction (see `resolve_portfolio`), which is not duplication for its own sake:
    // the gate script and every other route read `access.rs` as the single answer, and the
    // in-transaction read is the one that cannot race the write. Both are needed, and the
    // comment in `resolve_portfolio` says which one is authoritative.
    if let Target::Existing { portfolio_id } = target_of(pool, user_id, handle).await? {
        require_portfolio(pool, user_id, portfolio_id, Access::Owner)
            .await
            .map_err(|_| ApplyError::PortfolioNotFound)?;
    }

    // Only now, and still before `pool.begin()`. Read the stored proposal WITHOUT a
    // transaction, purely to resolve: the in-transaction read below stays the authority for
    // status and content, and this one only decides what to ask the provider. Placed after
    // the check above so that a caller who cannot write this portfolio — or whose handle is
    // not theirs at all — costs no provider quota; the anonymous OpenFIGI window is 25
    // requests a minute for the whole process.
    let resolutions = pre_resolve(pool, user_id, handle, resolver, budget).await;

    let mut tx = pool.begin().await.map_err(|e| {
        eprintln!("ERROR: staged apply: could not open a transaction: {e}");
        ApplyError::Database
    })?;

    // Lock the row for the rest of this transaction. Without it, two concurrent applies
    // both read `approved`, both flip (the second matching zero rows, which is caught), and
    // the second one still goes on to *validate* against a state it has no claim on. The
    // lock makes the second one wait and then read the truth.
    let row: Option<(i64, String, Value, DateTime<Utc>)> = sqlx::query_as(
        "SELECT id, status, payload, expires_at FROM agent_staged_batch
         WHERE handle = $1 AND user_id = $2
         FOR UPDATE",
    )
    .bind(handle)
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| { eprintln!("ERROR: staged apply: {e}"); ApplyError::Database })?;

    let (_, status, payload, expires_at) = row.ok_or(ApplyError::NotFound)?;

    match status.as_str() {
        "staged" => return Err(ApplyError::NotApproved),
        "approved" => {}
        "applied" => return Err(ApplyError::AlreadyApplied),
        // `discarded`, and anything a future migration adds. Refusing on the unknown case
        // is the only safe default: a status this function does not recognise is a status
        // whose rules it cannot enforce.
        _ => return Err(ApplyError::NotApproved),
    }

    // Serialise applies **for this user**, not just for this batch.
    //
    // The `FOR UPDATE` above locks one row of `agent_staged_batch`, and two batches are two
    // rows: it stops the same batch being applied twice and it stops nothing else. The
    // portfolio cap below counts `portfolios WHERE owner_id = $1`, and a plain count takes
    // no lock, so two approved `Target::New` batches — up to five may be pending — both
    // counted nine and both created a tenth. The comment here used to claim the flip made
    // that impossible; it did not, and the claim was the reason nobody checked.
    //
    // Same lock `stage` takes, same key, and it is an xact lock, so it is released by the
    // commit or the rollback with no cleanup path to get wrong. Order is advisory-then-row
    // here and advisory-only in `stage`, so there is no cycle to deadlock on.
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(user_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| { eprintln!("ERROR: staged apply: {e}"); ApplyError::Database })?;

    if expires_at <= Utc::now() {
        return Err(ApplyError::Expired);
    }

    // The claim. Repeating the status and expiry predicates here rather than trusting the
    // read above is what makes the single-use rule hold without the lock, and the lock is an
    // optimisation over this rather than the other way round.
    let flipped = sqlx::query(
        "UPDATE agent_staged_batch
            SET status = 'applied', applied_at = now()
          WHERE handle = $1 AND user_id = $2
            AND status = 'approved' AND expires_at > now()",
    )
    .bind(handle)
    .bind(user_id)
    .execute(&mut *tx)
    .await
    .map_err(|e| { eprintln!("ERROR: staged apply: {e}"); ApplyError::Database })?;

    if flipped.rows_affected() == 0 {
        // The flip refused although the read above said `approved` and unexpired. There are
        // two ways that happens and they are not the same answer: the database clock is
        // ahead of the application's — the flip compares `expires_at` against the
        // *database's* `now()` while the check above used `Utc::now()` — or the row moved
        // between the read and the lock. Answering `already_applied` to a batch that was
        // never written tells an agent its rows are in the database when they are not, which
        // is the one thing this module promises not to do. The row is locked by this
        // transaction, so this read describes the state the flip saw rather than racing it.
        let state: Option<(String, DateTime<Utc>)> = sqlx::query_as(
            "SELECT status, expires_at FROM agent_staged_batch WHERE handle = $1 AND user_id = $2",
        )
        .bind(handle)
        .bind(user_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| { eprintln!("ERROR: staged apply: {e}"); ApplyError::Database })?;

        return Err(match state {
            Some((status, _)) if status == "applied" => ApplyError::AlreadyApplied,
            Some(_) => ApplyError::Expired,
            None => ApplyError::NotFound,
        });
    }

    let proposal: Proposal = serde_json::from_value(payload).map_err(|e| {
        eprintln!("ERROR: staged apply: stored payload does not deserialize: {e}");
        ApplyError::Database
    })?;
    validate(&proposal).map_err(ApplyError::Rejected)?;

    let (portfolio_id, base_currency) =
        resolve_portfolio(&mut tx, user_id, &proposal.target).await?;

    let mut asset_ids = Vec::new();
    let mut written: i64 = 0;
    let mut skipped: i64 = 0;

    for pa in &proposal.assets {
        let asset_id =
            resolve_asset(&mut tx, portfolio_id, &base_currency, pa, &resolutions).await?;
        asset_ids.push(asset_id);

        // How many rows the database already holds per key — the coverage budget. Read once
        // per *proposal-asset entry*, not once per asset: `validate` does not refuse two
        // entries naming the same symbol, and this read is inside the transaction, so a
        // second entry naming an asset the first one wrote is covered by those writes.
        // Each staged row consumes one unit of coverage for its key if any is left, and is
        // written only when none is left; a row this batch writes adds no coverage of its
        // own within its own entry. A key staged N times against M stored rows therefore
        // writes `max(0, N - M)`: N identical fills all land, and re-staging the same
        // statement still adds nothing (#83).
        //
        // The budget is per batch and nothing backs it across batches. Two applies of
        // *different* handles for one asset each read their budget before either writes, so
        // both write everything: `FOR UPDATE` above locks the batch row, not the asset, and
        // `transactions` carries no constraint that would notice. The set rule this replaced
        // had the same hole, and closing it needs a fill id rather than a different map.
        let mut covered = existing_key_counts(&mut tx, asset_id).await?;

        for pt in &pa.transactions {
            let key = dup_key(&pt.date, pt.r#type, &pt.quantity, &pt.price, &pt.fee).ok_or_else(|| {
                eprintln!("ERROR: staged apply: a staged money string will not parse");
                ApplyError::Database
            })?;
            if let Some(remaining) = covered.get_mut(&key)
                && *remaining > 0
            {
                // A stored row already covers this one.
                *remaining -= 1;
                skipped += 1;
                continue;
            }

            let create = TransactionCreate {
                r#type: pt.r#type,
                quantity: Decimal::from_str_exact(&pt.quantity).map_err(|_| ApplyError::Database)?,
                price: Decimal::from_str_exact(&pt.price).map_err(|_| ApplyError::Database)?,
                fee: Decimal::from_str_exact(&pt.fee).map_err(|_| ApplyError::Database)?,
                date: chrono::DateTime::parse_from_rfc3339(&format!("{}T00:00:00Z", pt.date))
                    .map(|d| d.with_timezone(&Utc))
                    .map_err(|e| { eprintln!("ERROR: staged apply: {e}"); ApplyError::Database })?,
            };
            tx_service::insert(&mut tx, asset_id, &create)
                .await
                .map_err(|e| {
                    // Roll the claim back with the failure: see the doc comment. sqlx
                    // rolls the whole transaction back on drop without a commit, so this
                    // only has to stop, not undo.
                    ApplyError::Refused(e)
                })?;
            written += 1;
        }
    }

    tx.commit().await.map_err(|_| ApplyError::Database)?;

    Ok(Applied {
        portfolio_id,
        asset_ids,
        transaction_count: written,
        skipped_duplicates: skipped,
    })
}

/// What the provider knows about the identity of each asset in one stored proposal.
///
/// Reads the payload and the stored preview without a transaction, on purpose: this runs
/// before `apply_with_resolver` takes the row lock, the per-user advisory lock and one of
/// five pooled connections, and the point of the whole pre-pass is that the network calls do
/// not happen inside those. The read is therefore advisory — the in-transaction read remains
/// the authority for status and content, and anything this pass gets wrong or misses costs a
/// resolution and nothing else.
///
/// A batch staged after Task 6 already carries per-row outcomes in its preview. Those rows
/// that came back resolved at stage time are used as-is — the human approved that answer, and
/// approving must not re-ask a provider about it — while only the rows that came back
/// unverified (or a batch staged before any resolution was stored) are asked again here.
///
/// Resolved as one batch, not one call per asset: `IdentityResolver::resolve_many` chunks the
/// request itself (ten ISINs anonymous, a hundred with a key), which is the only way a full
/// import fits inside OpenFIGI's rate limit.
///
/// Returns an empty map when the batch cannot be read or parsed, the batch has no ISINs, or
/// nothing resolves. All of those are the same answer — `apply` will write the affected
/// assets identity-less — and all are non-fatal by §7's import column: a provider outage must
/// not turn into a create outage.
async fn pre_resolve(
    pool: &PgPool,
    user_id: i64,
    handle: &str,
    resolver: &dyn IdentityResolver,
    budget: Option<&crate::rate_limit::RequestBudget>,
) -> HashMap<(String, Option<String>), Resolution> {
    let row: Option<(Value, Value)> = match sqlx::query_as(
        "SELECT payload, preview FROM agent_staged_batch WHERE handle = $1 AND user_id = $2",
    )
    .bind(handle)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    {
        Ok(row) => row,
        Err(e) => {
            // A batch this pass cannot read is one `apply` is about to answer properly, with
            // `NotFound`, `NotApproved` or `Database` from inside the transaction. Answering
            // here would be a second authority on the same question, and a worse-worded one.
            eprintln!("WARN: staged apply: could not read a payload to resolve: {e}");
            return HashMap::new();
        }
    };
    let Some((payload, preview)) = row else {
        return HashMap::new();
    };
    let Ok(proposal) = serde_json::from_value::<Proposal>(payload) else {
        return HashMap::new();
    };

    // The stage-time outcomes, one per asset in document order. `stage_import` builds one
    // `ItemRequest` per proposal asset, in order, and `resolve_batch` answers one
    // `ItemResult` per request in the same order, so the stored array and this asset list
    // line up by position. Matching by `client_ref` (the asset's symbol) would be wrong
    // here: `validate` does not refuse two assets naming one symbol, while the array
    // alignment is exact.
    let stored: Vec<StoredResolution> = preview
        .get("resolution")
        .and_then(Value::as_array)
        .map(|rows| rows.iter().filter_map(parse_stored_resolution).collect())
        .unwrap_or_default();

    let mut resolutions = HashMap::new();
    // The keys still to ask about, deduplicated in document order, so a statement that names
    // one fund twice asks about it once. `resolve_many` answers one outcome per query, in
    // order.
    let mut ask: Vec<(String, Option<String>)> = Vec::new();

    for (i, pa) in proposal.assets.iter().enumerate() {
        let Some(key) = asset_key(pa) else {
            continue;
        };
        if let Some(s) = stored.get(i)
            && s.kind == "resolved"
            && let (Some(provider_symbol), Some(source)) = (&s.provider_symbol, s.source)
        {
            // Use the stage-time answer, exactly as the human saw it. The provider is the
            // apply-time resolver's own name, because the preview records the rule and the
            // symbol but not which adapter produced them (§4.1); this deployment has one
            // adapter, so the two cannot drift.
            resolutions.insert(
                key,
                Resolution {
                    provider: resolver.provider().to_string(),
                    provider_symbol: provider_symbol.clone(),
                    source,
                },
            );
        } else if !ask.contains(&key) {
            ask.push(key);
        }
    }

    if ask.is_empty() {
        return resolutions;
    }

    // The same resolver the preview uses, so a row apply re-asks cannot be answered by
    // different rules than the row the human approved: the table is consulted first (a
    // human's single-venue answer is reused even though a proposal states no venue), the
    // charge is taken after dedupe, and a spent budget degrades to "no identity" instead of
    // failing the apply.
    let items: Vec<ItemRequest> = ask
        .iter()
        .enumerate()
        .map(|(i, (isin, mic))| ItemRequest {
            client_ref: i.to_string(),
            isin: isin.clone(),
            exchange: mic.clone().unwrap_or_default(),
        })
        .collect();
    let batch = match resolve_batch_budgeted(
        pool,
        resolver,
        &items,
        budget.map(|budget| (budget, user_id)),
    )
    .await
    {
        Ok(batch) => batch,
        // A read failure or a spent budget is not a reason to refuse the write: the rows
        // land identity-less, which is §7's import column.
        Err(_) => return resolutions,
    };

    for (key, result) in ask.into_iter().zip(batch.items) {
        let ItemOutcome::Resolved {
            provider_symbol,
            rule,
            ..
        } = result.outcome
        else {
            // Every other row of §7's taxonomy means "no identity to store": ambiguous,
            // unknown, no universal id, provider down, rate-limited. None of them is a
            // reason to refuse the write.
            continue;
        };
        resolutions.insert(
            key,
            Resolution {
                provider: resolver.provider().to_string(),
                provider_symbol,
                source: rule,
            },
        );
    }

    resolutions
}

/// One row of the preview's stored `resolution` array, narrowed to what apply needs.
struct StoredResolution {
    kind: String,
    provider_symbol: Option<String>,
    source: Option<&'static str>,
}

/// Parse a stored resolution row, tolerating the fields apply does not need.
fn parse_stored_resolution(value: &Value) -> Option<StoredResolution> {
    let kind = value.get("kind")?.as_str()?;
    let provider_symbol = value
        .get("provider_symbol")
        .and_then(Value::as_str)
        .map(str::to_string);
    let source = value.get("rule").and_then(Value::as_str).map(|rule| match rule {
        "human" => "human",
        "isin+venue" => "isin+venue",
        _ => "isin-unique",
    });
    Some(StoredResolution {
        kind: kind.to_string(),
        provider_symbol,
        source,
    })
}

/// The identity of one staged asset, as both the pre-pass and `resolve_asset` spell it.
///
/// One function rather than the expression written twice: the two must agree, and the way a
/// lookup silently stops matching is that one side uppercases and the other does not.
///
/// The venue half is always `None` today — `ProposalAsset` carries no MIC — and it is in the
/// key rather than dropped because identity is `(isin, venue)` everywhere else in this slice.
/// A bare-ISIN key would keep agreeing after the protocol gains a venue, which is the one
/// moment the two spellings would diverge.
fn asset_key(pa: &ProposalAsset) -> Option<(String, Option<String>)> {
    let isin = pa.isin.as_deref()?.trim().to_ascii_uppercase();
    if isin.is_empty() {
        return None;
    }
    Some((isin, None))
}

/// The target named by the stored proposal, read before the transaction opens so the
/// `access.rs` check can happen there. `NotFound` if the handle is not this user's.
async fn target_of(pool: &PgPool, user_id: i64, handle: &str) -> Result<Target, ApplyError> {
    let payload: Option<Value> = sqlx::query_scalar(
        "SELECT payload FROM agent_staged_batch WHERE handle = $1 AND user_id = $2",
    )
    .bind(handle)
    .bind(user_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| { eprintln!("ERROR: staged apply: {e}"); ApplyError::Database })?;
    let payload = payload.ok_or(ApplyError::NotFound)?;
    // The payload is the whole proposal; the target is a field of it. Reading the payload
    // as a `Target` directly — which is what this did first — fails with serde's
    // "missing field `kind`", and because every failure here collapses to one code, the
    // message that named the real cause was the only thing left to follow.
    let proposal: Proposal = serde_json::from_value(payload).map_err(|e| {
        eprintln!("ERROR: staged apply: could not read the payload: {e}");
        ApplyError::Database
    })?;
    Ok(proposal.target)
}

/// The portfolio to write into, creating it when the proposal asked for a new one, and its
/// base currency.
///
/// The base currency comes back with the id because `resolve_asset` needs it: an asset
/// staged without a currency takes the portfolio's, which is what the preview promises the
/// human, and reading it from the row rather than assuming it is the only way the two can
/// agree for a `Target::Existing` whose base currency has nothing to do with the proposal.
///
/// The `existing` branch goes through `access.rs` like every other caller-supplied id. That
/// is not ceremony: without it, a token could name any portfolio in the database by counting
/// integers, and the batch would write into it after a human approved a preview that named a
/// different one.
async fn resolve_portfolio(
    tx: &mut sqlx::PgConnection,
    user_id: i64,
    target: &Target,
) -> Result<(i64, String), ApplyError> {
    match target {
        Target::New {
            name,
            base_currency,
        } => {
            // The authoritative copy of the check. `stage` refuses early so a human is never
            // asked to approve a batch that cannot land, but the count can move between
            // staging and apply, and this is the statement that creates the row — so this is
            // the one that decides. It runs on the open transaction, inside the user-level
            // advisory lock taken above, so two concurrent applies cannot both count nine
            // and both create a tenth.
            let (portfolios,): (i64,) = sqlx::query_as(
                "SELECT count(*) FROM portfolios WHERE owner_id = $1",
            )
            .bind(user_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| { eprintln!("ERROR: staged apply: {e}"); ApplyError::Database })?;
            if portfolios >= MAX_PORTFOLIOS_PER_USER {
                return Err(ApplyError::TooManyPortfolios {
                    given: portfolios,
                    max: MAX_PORTFOLIOS_PER_USER,
                });
            }

            let (id, stored): (i64, String) = sqlx::query_as(
                "INSERT INTO portfolios (name, description, currency, base_currency, owner_id)
                 VALUES ($1, $2, $3, $3, $4) RETURNING id, base_currency",
            )
            .bind(name)
            .bind("Created by an agent import")
            .bind(base_currency)
            .bind(user_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| { eprintln!("ERROR: staged apply: {e}"); ApplyError::Database })?;
            Ok((id, stored))
        }
        Target::Existing { portfolio_id } => {
            // `require` answers on a pool, and this is a connection. The ownership answer
            // cannot be taken outside the transaction that writes, or the portfolio could
            // change owner between the check and the write, so the same predicate is
            // restated here against the open transaction. The base currency is read in the
            // same statement, so it is the value the row had when ownership was proven.
            let row: Option<(i64, String)> = sqlx::query_as(
                "SELECT owner_id, base_currency FROM portfolios WHERE id = $1",
            )
            .bind(portfolio_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| { eprintln!("ERROR: staged apply: {e}"); ApplyError::Database })?;
            match row {
                Some((uid, base_currency)) if uid == user_id => {
                    Ok((*portfolio_id, base_currency))
                }
                _ => Err(ApplyError::PortfolioNotFound),
            }
        }
    }
}

/// Find the asset by symbol, or create it.
///
/// Merge is by uppercased symbol within the target portfolio. Migration
/// `0006_asset_symbol_unique.sql` put a real constraint under that identity —
/// `uq_assets_portfolio_symbol`, unique on `(portfolio_id, upper(symbol))` — so this lookup
/// is a friendly answer in front of a rule the database enforces, not the whole rule. Two
/// callers racing here still both pass the `SELECT`, and exactly one `INSERT` lands; the
/// other gets a database error, which is the correct outcome and the reason the index
/// exists. `services::assets::insert` says the same thing at its own site, and the two
/// comments are meant to be read as one statement.
///
/// The lookup compares `upper(symbol)` rather than the bare column because the constraint
/// expression is `upper(symbol)`: a legacy row stored as `aapl` has to be found here and
/// reused, not missed and then re-inserted against the index as a raw violation.
///
/// `base_currency` is the fallback for an asset that arrived without one, and it is the
/// portfolio's, never a literal. Defaulting to `"USD"` here would contradict the preview the
/// human approved — which says, in as many words, that the asset takes the portfolio's base
/// currency — and would silently price a EUR holding in dollars.
async fn resolve_asset(
    tx: &mut sqlx::PgConnection,
    portfolio_id: i64,
    base_currency: &str,
    pa: &crate::agent::protocol::ProposalAsset,
    resolutions: &HashMap<(String, Option<String>), Resolution>,
) -> Result<i64, ApplyError> {
    let symbol = pa.symbol.to_uppercase();
    // `upper(symbol)` to match the constraint migration 0006 puts on
    // `(portfolio_id, upper(symbol))`, for the same reason `services::assets::insert` does:
    // an asset row stored as `aapl` must be found here and reused, not missed and then
    // re-inserted against the index. Reusing is also the correct answer for a staged import
    // specifically — the whole point of the lookup is that re-staging the same statement
    // lands on the same asset rather than writing a second one.
    let found: Option<i64> =
        sqlx::query_scalar("SELECT id FROM assets WHERE portfolio_id = $1 AND upper(symbol) = $2")
            .bind(portfolio_id)
            .bind(&symbol)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| { eprintln!("ERROR: staged apply: {e}"); ApplyError::Database })?;

    if let Some(id) = found {
        return Ok(id);
    }

    // The resolution the pre-pass obtained, or nothing. A miss is not a refusal — §7's
    // import column again: the asset lands priced by its label and §13.1 repairs it later.
    let identity = asset_key(pa).and_then(|key| resolutions.get(&key));

    let create = AssetCreate {
        symbol: pa.symbol.clone(),
        name: pa.name.clone().unwrap_or_else(|| pa.symbol.clone()),
        asset_type: pa.asset_type.clone(),
        sector: None,
        currency: pa
            .currency
            .clone()
            .unwrap_or_else(|| base_currency.to_string()),
        isin: pa.isin.clone().unwrap_or_default(),
        // A staged proposal carries no venue — `ProposalAsset` has no MIC field — so the
        // asset takes the same "the statement did not say" value an empty `AssetCreate` does.
        exchange: String::new(),
    };
    let asset = asset_service::insert_with_identity(tx, portfolio_id, &create, identity)
        .await
        .map_err(ApplyError::Refused)?;
    Ok(asset.id)
}

/// The rows already stored for one asset, as duplicate keys with their counts.
///
/// A `HashMap`, not a `HashSet`, because a broker statement can legitimately contain two
/// fills identical across all five key fields — order splitting at Degiro produces exactly
/// that — and set membership would make the second fill unimportable through this path
/// forever (#83). The apply loop writes a staged row only when its running count for the
/// key exceeds the stored count.
async fn existing_key_counts(
    tx: &mut sqlx::PgConnection,
    asset_id: i64,
) -> Result<std::collections::HashMap<DupKey, i64>, ApplyError> {
    let rows: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT date::text, upper(btrim(type)), quantity, price, fee
           FROM transactions WHERE asset_id = $1",
    )
    .bind(asset_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(|e| { eprintln!("ERROR: staged apply: {e}"); ApplyError::Database })?;

    let mut out = std::collections::HashMap::new();
    for (date, ty, quantity, price, fee) in rows {
        // A stored row this code cannot parse is skipped rather than fatal: it predates the
        // closure, and refusing to import anything into an asset that holds one legacy row
        // would be a worse outcome than possibly re-importing a row nobody can read.
        let qty = Decimal::from_str_exact(&quantity).ok();
        let prc = Decimal::from_str_exact(&price).ok();
        let fee = Decimal::from_str_exact(&fee).ok();
        if let (Some(q), Some(p), Some(f)) = (qty, prc, fee) {
            *out.entry(DupKey {
                date: date.chars().take(10).collect(),
                tx_type: ty,
                quantity: q,
                price: p,
                fee: f,
            })
            .or_insert(0) += 1;
        }
    }
    Ok(out)
}
