//! The backup bundle: its format, its versioning, and the code that reads and
//! writes it.
//!
//! Everything SQL in this module is written to the portability discipline in
//! `docs/superpowers/specs/2026-11-13-backup-export-restore-design.md`
//! (*Portability discipline*) so that the engine-selection work is a mechanical
//! change here rather than a rewrite. `scripts/check_backup_portability.sh`
//! enforces it statically; do not weaken that script to make a statement fit.

pub mod detail;
pub mod export;
pub mod restore;
pub mod schema;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The literal `format` every bundle must carry. A file that is not a bundle
/// fails here, with a clear message, rather than at the first missing field.
pub const FORMAT_TAG: &str = "portfolio-prism-backup";

/// The bundle version this build **writes**. The writer uses this rather than a
/// literal, and `export::tests::the_written_schema_version_is_the_newest_accepted`
/// fails if it is ever bumped on its own: a bundle this build writes must be a bundle
/// this build can read back.
pub const CURRENT_SCHEMA_VERSION: i64 = 3;

/// The schema versions this build accepts, oldest first.
///
/// **A released version is never dropped from this list.** Released `vN.json` files
/// are not edited: a format change adds the next `vN.json`, adds the upgrade from the
/// old version, and *appends* the new version here. Replacing an old version would make
/// every backup a user already downloaded unrestorable, and the newest-accepted check
/// would still pass because it only looks at the newest —
/// `accepted_versions_are_exactly_v1_v2_and_v3` is what fails if an old version disappears.
///
/// Written out rather than derived from `CURRENT_SCHEMA_VERSION`: a derived list has
/// exactly one member, and a bump would silently drop its predecessor — which is the
/// failure this list exists to prevent.
pub const ACCEPTED_VERSIONS: &[i64] = &[1, 2, 3];

/// Application-level ceiling on an uploaded bundle, enforced **per route**: a
/// handler opens its own stream with `data.open(MAX_BUNDLE_BYTES.bytes())` rather
/// than raising a global Rocket `Limits` entry for one endpoint, and must treat a
/// capped read (`is_complete() == false`) as the module's `413` — Rocket does not
/// refuse that request on its own. The byte check in `parse_and_validate` is
/// defense-in-depth behind that, not the first line of defence.
pub const MAX_BUNDLE_BYTES: usize = 8 * 1024 * 1024;

/// Ceiling on the rows one bundle carries: `portfolios + assets + transactions +
/// prices`. The same number is enforced on the way in (`collect`, so both `preview`
/// and `restore`) and on the way out (`export::cap_error`), so the two ends cannot
/// disagree about what this build is willing to write.
///
/// **The cap is mode-blind.** Price rows count whether or not `apply_prices` was asked
/// for, so a bundle whose price section alone exceeds the ceiling is refused even by a
/// restore that would write none of those rows. Accepted deliberately rather than
/// overlooked: an app-produced bundle cannot reach that state, because export counts
/// price rows too and refuses the same selection on the way out — only a hand-authored
/// file can carry 50k prices over a portfolio of three rows — and one number shared by
/// export, preview and restore is worth more than a ceiling whose meaning changes with
/// a query parameter. A caller that hits it is told the row limit and the remedy.
pub const MAX_BUNDLE_ROWS: usize = 50_000;

/// Server-side switches for the backup feature, read once at startup.
///
/// Takes the same injected-environment shape as `StartupConfig::from_env_with`,
/// because `std::env::set_var` is `unsafe` in edition 2024 and the integration
/// tests run multi-threaded: a test that needs prices restorable must construct
/// this rather than mutate the process environment.
#[derive(Debug, Clone, Default)]
pub struct BackupConfig {
    /// Whether a restore may write the bundle's `prices` section. Off by default, and
    /// the flag now means only what it says: a restore writes price history.
    ///
    /// It used to mean considerably more. `historical_prices` had no `owner_id`, so a
    /// restore that wrote it was one tenant writing market data every other tenant's
    /// dated reports read. Closes live in `asset_prices` now, keyed by `asset_id`, and
    /// an asset is reached through `portfolio_id` and `portfolios.owner_id` — so the
    /// rows a restore writes are transitively the caller's own. The flag stays because
    /// turning a restore into a writer of history is still a choice an operator makes,
    /// not a default: a bundle can fill a restored portfolio's chart with whatever
    /// closes its author typed.
    pub allow_price_restore: bool,
}

impl BackupConfig {
    /// The only spellings that mean on, after trimming and lowercasing. One rule, so
    /// `from_env_with` and `main`'s warning cannot disagree about what the operator
    /// wrote. Anything outside both accepted sets means off: this flag decides whether
    /// a restore writes price history, so it fails closed.
    pub fn is_on(raw: &str) -> bool {
        matches!(raw.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
    }

    /// The spellings that mean off — the mirror of `is_on`, and just as closed.
    /// `main` treats a value in either set as a decision and stays quiet about it;
    /// a WARN that fires on `0` is a WARN operators learn to ignore, including the
    /// one that matters.
    pub fn is_off(raw: &str) -> bool {
        matches!(raw.trim().to_ascii_lowercase().as_str(), "0" | "false" | "no")
    }

    /// Whether the value means anything to this build, in either direction. This is
    /// what `main` tests before calling a value unrecognised — `!is_on` alone would
    /// warn about an intentional `0`.
    pub fn is_recognised(raw: &str) -> bool {
        Self::is_on(raw) || Self::is_off(raw)
    }

    pub fn from_env() -> Self {
        Self::from_env_with(&|key| std::env::var(key).ok())
    }

    pub fn from_env_with(env: &dyn Fn(&str) -> Option<String>) -> Self {
        Self {
            allow_price_restore: env("BACKUP_ALLOW_PRICE_RESTORE")
                .is_some_and(|v| Self::is_on(&v)),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Bundle {
    pub format: String,
    pub schema_version: i64,
    /// RFC 3339 UTC, informational. Excluded from the round-trip equality test.
    pub created_at: String,
    pub portfolios: Vec<BundlePortfolio>,
    /// Absent unless requested at export time. Flat, because a close is keyed by the
    /// asset's label rather than by a portfolio: one row per `(label, date)` is written to
    /// every restored asset holding that label.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prices: Vec<BundlePrice>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BundlePortfolio {
    /// Bundle-local label (`p1`, `p2`), unique bundle-wide: portfolio refs and asset
    /// refs share one namespace, so an asset ref may not equal a portfolio ref
    /// either. Never a database id and never persisted. Restore uses it only to map
    /// transaction provenance to newly allocated portfolio ids; nesting carries the
    /// parent/child link. `ref` is a Rust keyword, hence the rename.
    #[serde(rename = "ref")]
    pub bundle_ref: String,
    pub name: String,
    pub description: Option<String>,
    pub currency: String,
    pub base_currency: String,
    pub assets: Vec<BundleAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BundleAsset {
    /// Bundle-local label (`a1`, `a2`), unique in the same namespace as the portfolio
    /// refs. Never a database id and never read during restore — the portfolio that
    /// nests the asset is its parent, so no label has to carry that link.
    #[serde(rename = "ref")]
    pub bundle_ref: String,
    pub symbol: String,
    pub name: String,
    /// One of the asset types the application produces. The `enum` in the generated
    /// artifact comes from the same constant the server validates against.
    #[schemars(schema_with = "asset_type_schema")]
    pub asset_type: String,
    pub sector: Option<String>,
    pub currency: String,
    pub isin: Option<String>,
    /// ISO 10383 MIC, uppercase. `v2` added it: a venue that does not survive a bundle is
    /// not an identity, and a bundle is this app's documented recovery path.
    pub exchange: Option<String>,
    pub transactions: Vec<BundleTransaction>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BundleTransaction {
    /// Portfolio ref naming the transaction's original portfolio.
    pub provenance_portfolio_ref: String,
    /// One of the transaction types the engines replay. The `enum` in the generated
    /// artifact comes from the same constant the server validates against.
    #[schemars(schema_with = "transaction_type_schema")]
    pub r#type: String,
    /// Decimal as a string, matching the TEXT column and `models::Transaction`.
    pub quantity: String,
    pub price: String,
    pub fee: String,
    /// RFC 3339 UTC datetime, matching `models::Transaction::date`.
    pub date: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BundlePrice {
    // The asset's label, not a database id and not necessarily the spelling the provider
    // was asked for: export writes the label of the asset the close belongs to, and
    // restore looks that label up among the assets it is creating. A plain comment and
    // not a doc comment, because schemars writes `///` into the published schema and this
    // field's wording is not worth changing a released schema artifact for.
    pub symbol: String,
    /// `YYYY-MM-DD`, matching the `DATE` column the close is stored in
    /// (`asset_prices.date`).
    pub date: String,
    pub close_price: String,
}

/// The asset types the application produces, and the only ones a bundle may carry.
///
/// This is the app's vocabulary, not a guess at one: `AssetType` in
/// `frontend/src/types.ts`, offered verbatim by the create-asset dropdown
/// (`frontend/src/components/PortfolioDetail.tsx`) and returned by the backend's own
/// ISIN lookup (`api_routes::lookup`).
///
/// Deliberately **not** a permissive superset. It used to read
/// `["STOCK", "FUND", "ETF", "BOND", "CASH"]`: three of those five are unreachable
/// from the app, while `CRYPTO` and `MUTUAL_FUND` — which the app produces from the
/// dropdown, from the ISIN lookup, and from its own demonstration portfolio
/// (`frontend/src/App.tsx`) — were missing. Export copies `asset_type` verbatim and
/// never validates it, so a portfolio holding either type exported cleanly and then
/// 422s on restore: after the user is already holding the file. A set that does not
/// describe the app is worse than no set, because it fails at the worst moment.
///
/// The residual gap, stated rather than hidden: `create_asset` stores any uppercased
/// string with no membership check (`api_routes::transactions.rs:75`), so a caller
/// who posts `asset_type: "BOND"` directly can still write a row whose bundle will
/// not restore. That is the spec's chosen rule — "an unknown value is a validation
/// error, not a row that silently never matches" — and closing it means constraining
/// `create_asset`, which is a different feature's decision.
pub const KNOWN_ASSET_TYPES: &[&str] = &["STOCK", "CRYPTO", "ETF", "MUTUAL_FUND"];

/// The transaction types the engines replay — `tax_engine.rs` and `stats_engine.rs`
/// branch on exactly these three, and `TransactionType` in `frontend/src/types.ts`
/// offers exactly these three.
///
/// `DIVIDEND` used to be listed here and nothing in the application writes it:
/// `docs/superpowers/specs/2026-11-09-tax-report-and-statement-design.md` rules
/// dividends out explicitly ("The app does not record them"). Dead vocabulary in a
/// persisted format contract is what this module's version policy exists to avoid.
pub const KNOWN_TRANSACTION_TYPES: &[&str] = &["BUY", "SELL", "SPLIT"];

/// A JSON Schema string restricted to `values`, for [`asset_type_schema`] and
/// [`transaction_type_schema`].
fn enumerated_string(values: &[&str]) -> schemars::Schema {
    serde_json::from_value(serde_json::json!({ "type": "string", "enum": values }))
        .expect("an array of strings is a JSON Schema")
}

/// The `asset_type` schema, built from [`KNOWN_ASSET_TYPES`] rather than written out.
///
/// `schema_with` is a derive feature of the `schemars` dependency this module already
/// has, so the artifact enumerates the *same* set `collect()` enforces instead of
/// carrying a second list that can drift from it. Before this, `v1.json` declared
/// `asset_type` as a bare `"type": "string"` while the spec claimed "the schema
/// enumerates them".
fn asset_type_schema(_gen: &mut schemars::SchemaGenerator) -> schemars::Schema {
    enumerated_string(KNOWN_ASSET_TYPES)
}

/// The `transaction.type` schema, from [`KNOWN_TRANSACTION_TYPES`], for the same
/// reason as [`asset_type_schema`].
fn transaction_type_schema(_gen: &mut schemars::SchemaGenerator) -> schemars::Schema {
    enumerated_string(KNOWN_TRANSACTION_TYPES)
}

/// Every label the bundle holds, with the number of assets holding it: a `prices[]`
/// row is written once per asset whose label matches, so this map is the multiplier
/// that turns the file's price rows into the rows a restore writes.
///
/// Labels are folded with `to_uppercase`, which is the fold [`validate`] uses for the
/// per-portfolio duplicate rule and the fold `restore` applies in SQL
/// (`upper(a.symbol) = upper($1)`). It is at least as aggressive as Postgres's `upper()`
/// in the `C` locale, so a non-ASCII label can only make this count *higher* than the
/// rows `apply` writes — the safe direction for a ceiling.
pub fn label_fan_out(bundle: &Bundle) -> std::collections::HashMap<String, usize> {
    let mut held: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for asset in bundle.portfolios.iter().flat_map(|p| &p.assets) {
        *held.entry(asset.symbol.to_uppercase()).or_insert(0) += 1;
    }
    held
}

/// Total rows a restore has to write for this bundle, against `MAX_BUNDLE_ROWS`.
///
/// Price rows are included because a restore inserts them too, in the same
/// transaction as everything else — and because one price row is **not** one row.
/// `restore::apply` inserts it once for every asset in the bundle whose label matches
/// (`WHERE upper(a.symbol) = upper($1) AND a.portfolio_id = ANY($4)`), so the price term
/// here is that fan-out and not `bundle.prices.len()`.
///
/// Counting the file's rows instead bounds nothing that matters: 5,000 portfolios each
/// holding one asset labelled `AAA`, plus 45,000 distinct `(AAA, date)` closes, is a
/// bundle of 50,000 rows — exactly at the cap — that writes 225,000,000 `asset_prices`
/// rows inside one `SERIALIZABLE` transaction, holding the connection and the row locks
/// for the whole of it. That is the exhaustion the ceiling exists to prevent, reached by
/// arithmetic the flat count did not do. A price row no asset in the bundle holds counts
/// zero here, which is exactly what `apply` writes for it.
pub fn row_count(bundle: &Bundle) -> usize {
    let owned: usize = bundle.portfolios.iter().fold(0usize, |acc, p| {
        acc + 1 + p.assets.iter().fold(0usize, |a, ast| a + 1 + ast.transactions.len())
    });
    if bundle.prices.is_empty() {
        return owned;
    }
    // One map for the whole bundle: comparing every price row against every asset would
    // make the *check* quadratic on the bundles it exists to refuse.
    let fan_out = label_fan_out(bundle);
    let prices: usize = bundle
        .prices
        .iter()
        .map(|p| fan_out.get(&p.symbol.to_uppercase()).copied().unwrap_or(0))
        .sum();
    owned + prices
}

/// One reason a bundle is not usable, addressed by bundle path rather than by
/// table row, because the bundle is what the user is holding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ValidationError {
    pub path: String,
    pub reason: String,
}

/// How many validation errors a response names. A bad multi-megabyte file must
/// not produce a multi-megabyte error.
pub const MAX_REPORTED_ERRORS: usize = 20;

/// Everything that can stop a bundle before a transaction is opened.
#[derive(Debug)]
pub enum BundleError {
    /// Not JSON, or not UTF-8. A `422`, never a `500`.
    Unparseable(String),
    /// JSON, but not a backup bundle (wrong `format`).
    NotABundle,
    /// A `schema_version` outside `ACCEPTED_VERSIONS`.
    UnsupportedVersion { found: i64 },
    /// Structurally a bundle, semantically not usable. The `bool` is "more
    /// errors were found than are reported".
    Invalid(Vec<ValidationError>, bool),
}

impl BundleError {
    /// Every bundle failure is the caller's fault, so every one is a `422`.
    /// Nothing here is a server failure, and nothing here is a `404`: a bundle
    /// names no server-side resource.
    pub fn status(&self) -> rocket::http::Status {
        rocket::http::Status::UnprocessableEntity
    }

    pub fn body(&self) -> serde_json::Value {
        use serde_json::json;
        match self {
            BundleError::Unparseable(e) => json!({ "error": "the upload is not valid JSON", "detail": e }),
            BundleError::NotABundle => json!({
                "error": format!("not a {FORMAT_TAG} bundle"),
                "detail": "the `format` field is missing or does not match",
            }),
            BundleError::UnsupportedVersion { found } => json!({
                "error": format!("unsupported schema_version {found}"),
                "accepted": ACCEPTED_VERSIONS,
                "detail": "this build cannot read that bundle version; restore it with a build that lists it",
            }),
            BundleError::Invalid(errors, more) => json!({
                "error": "the bundle failed validation",
                "errors": errors,
                "more_errors": more,
            }),
        }
    }
}

/// Parse, check the version, and validate. **Everything that can reject a bundle
/// without touching the database happens here**, so the transaction is only ever
/// about consistency, never about typos.
pub fn parse_and_validate(raw: &[u8]) -> Result<Bundle, BundleError> {
    if raw.len() > MAX_BUNDLE_BYTES {
        return Err(BundleError::Invalid(
            vec![ValidationError {
                path: String::new(),
                reason: format!(
                    "bundle is {} bytes, over the {MAX_BUNDLE_BYTES} byte limit",
                    raw.len()
                ),
            }],
            false,
        ));
    }

    // Read as a `Value` first, because the version has to be known before the current
    // structs claim the input: a `v1` bundle is a `v1` bundle, and upgrading it is a
    // step `upgrade_to_current` performs, not a side effect of an `Option` field
    // deserialising to `None`.
    let value: serde_json::Value = serde_json::from_slice(raw)
        .map_err(|e| BundleError::Unparseable(e.to_string()))?;

    if value.get("format").and_then(|f| f.as_str()) != Some(FORMAT_TAG) {
        return Err(BundleError::NotABundle);
    }
    let Some(version) = value.get("schema_version").and_then(|v| v.as_i64()) else {
        return Err(BundleError::Unparseable(
            "`schema_version` is missing or is not an integer".to_string(),
        ));
    };
    if !ACCEPTED_VERSIONS.contains(&version) {
        return Err(BundleError::UnsupportedVersion { found: version });
    }

    let bundle: Bundle = serde_json::from_value(upgrade_to_current(value, version))
        .map_err(|e| BundleError::Unparseable(e.to_string()))?;

    let (errors, more) = collect(&bundle);
    if errors.is_empty() {
        Ok(bundle)
    } else {
        Err(BundleError::Invalid(errors, more))
    }
}

/// The upgrade seam. Older bundles are rewritten into the current shape before
/// deserialisation: v1/v2 gain provenance refs from their containing portfolios, and
/// `exchange` remains nullable. The dispatch must exist and be called, or the first
/// real upgrade has nowhere to go (`restore.rs`'s `apply` says exactly this). It also
/// rewrites `schema_version`, so what the restore reports and logs is the shape it is
/// applying rather than the one the file arrived in.
fn upgrade_to_current(mut value: serde_json::Value, from: i64) -> serde_json::Value {
    if from < 3 {
        // v1 and v2 did not carry provenance. The containing portfolio is the only
        // origin available in those files, so assign its bundle ref to every transaction.
        if let Some(portfolios) = value.get_mut("portfolios").and_then(|v| v.as_array_mut()) {
            for portfolio in portfolios {
                let Some(portfolio_ref) = portfolio.get("ref").and_then(|v| v.as_str()).map(str::to_string) else {
                    continue;
                };
                if let Some(assets) = portfolio.get_mut("assets").and_then(|v| v.as_array_mut()) {
                    for asset in assets {
                        if let Some(transactions) = asset.get_mut("transactions").and_then(|v| v.as_array_mut()) {
                            for transaction in transactions {
                                if let Some(object) = transaction.as_object_mut() {
                                    object.insert(
                                        "provenance_portfolio_ref".to_string(),
                                        serde_json::Value::String(portfolio_ref.clone()),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        value["schema_version"] = serde_json::json!(3);
    }
    value
}

/// Append one error, unless the report is already at its cap — in which case set
/// `truncated`, so a caller can tell the user more errors were found than it
/// lists.
fn push_err(
    errors: &mut Vec<ValidationError>,
    truncated: &mut bool,
    path: String,
    reason: String,
) {
    if errors.len() < MAX_REPORTED_ERRORS {
        errors.push(ValidationError { path, reason });
    } else {
        *truncated = true;
    }
}

/// Field-level validation for callers that only need the list of errors.
pub fn validate(bundle: &Bundle) -> Vec<ValidationError> {
    collect(bundle).0
}

/// Field-level validation. Returns every error found, capped at
/// `MAX_REPORTED_ERRORS`, plus whether the cap suppressed any.
///
/// The cap rule lives in the free `push_err` function so it can be exercised on
/// its own; the closure below only curries the two accumulator borrows.
fn collect(bundle: &Bundle) -> (Vec<ValidationError>, bool) {
    let mut errors: Vec<ValidationError> = Vec::new();
    let mut truncated = false;
    let mut push = |path: String, reason: String| push_err(&mut errors, &mut truncated, path, reason);

    if bundle.portfolios.is_empty() {
        push("portfolios".into(), "a bundle must contain at least one portfolio".into());
    }
    if row_count(bundle) > MAX_BUNDLE_ROWS {
        push(String::new(), format!("bundle has {} rows, over the {MAX_BUNDLE_ROWS} row limit", row_count(bundle)));
    }
    if !is_rfc3339(&bundle.created_at) {
        push("created_at".into(), "not an RFC 3339 UTC datetime".into());
    }

    let mut seen_refs: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let portfolio_refs: std::collections::HashSet<&str> = bundle
        .portfolios
        .iter()
        .map(|portfolio| portfolio.bundle_ref.as_str())
        .collect();
    for (pi, p) in bundle.portfolios.iter().enumerate() {
        let pp = format!("portfolios[{pi}]");
        if !seen_refs.insert(p.bundle_ref.as_str()) {
            push(pp.clone(), format!("duplicate ref {:?}", p.bundle_ref));
        }
        if p.name.trim().is_empty() {
            push(format!("{pp}.name"), "must not be empty".into());
        }
        for (field, value) in [("currency", &p.currency), ("base_currency", &p.base_currency)] {
            if value.len() != 3 {
                push(format!("{pp}.{field}"), format!("{value:?} is not a 3-letter currency code"));
            }
        }

        // Per portfolio, deliberately, not bundle-wide. `ref` is a bundle-local label so its
        // namespace is the whole bundle; a symbol is an identity *within a portfolio*, and the
        // same security in two portfolios is the ordinary case — anyone holding a tax-free
        // wrapper beside a taxable account has it. A bundle-wide set here would refuse a
        // perfectly valid backup.
        let mut seen_symbols: std::collections::HashSet<String> = std::collections::HashSet::new();
        for (ai, a) in p.assets.iter().enumerate() {
            let ap = format!("{pp}.assets[{ai}]");
            // The same `seen_refs` set as portfolios, deliberately: a ref is a
            // bundle-local label, and a label that names two rows names neither. So
            // the labels must be unique bundle-wide, and because portfolio and asset
            // refs share one namespace, an asset ref may not equal a portfolio ref
            // either. This is a rule about labels as labels, not a key standing in
            // for a lookup: restore never reads a bundle ref as a database id. Its
            // two-pass insert map is only for provenance and maps to ids allocated by
            // `INSERT ... RETURNING id`; parent/child links still come from nesting.
            if !seen_refs.insert(a.bundle_ref.as_str()) {
                push(ap.clone(), format!("duplicate ref {:?}", a.bundle_ref));
            }
            if a.symbol.trim().is_empty() {
                push(format!("{ap}.symbol"), "must not be empty".into());
            } else if !seen_symbols.insert(a.symbol.to_uppercase()) {
                // Two assets, one portfolio, one symbol. Without this rule the bundle passes
                // validation and `restore::apply` discovers the collision mid-transaction as a
                // raw `uq_assets_portfolio_symbol` violation: a 500 for what is a bad upload,
                // with the constraint name as the only explanation. Validation is where a
                // bundle gets a path and a reason; the index is the backstop underneath it, and
                // both are wanted — the index because validation can be skipped by anything
                // writing to the database directly.
                //
                // Upper-cased to match the index expression, `upper(symbol)`. A bundle holding
                // both `aapl` and `AAPL` is a collision, and `restore` inserts the symbol
                // verbatim, so the case that differs is real and would otherwise reach the
                // insert.
                push(
                    ap.clone(),
                    format!("duplicate symbol {:?} in this portfolio", a.symbol),
                );
            }
            if a.name.trim().is_empty() {
                push(format!("{ap}.name"), "must not be empty".into());
            }
            if !KNOWN_ASSET_TYPES.contains(&a.asset_type.as_str()) {
                push(format!("{ap}.asset_type"),
                    format!("{:?} is not one of {:?}", a.asset_type, KNOWN_ASSET_TYPES));
            }
            if a.currency.len() != 3 {
                push(format!("{ap}.currency"), format!("{:?} is not a 3-letter currency code", a.currency));
            }
            // The venue is an ISO 10383 MIC, and `assets.exchange`'s CHECK stores only
            // the uppercase spelling (`exchange IS NULL OR exchange = upper(exchange)`).
            // Refusing a lowercase or unknown value here is what keeps a hand-edited
            // bundle from reaching that CHECK as a `500`: a bad upload is a `422` with a
            // path. The column is `TEXT` with no membership check, so the MIC table
            // (`services::identity`) is the only venue vocabulary there is.
            if let Some(mic) = &a.exchange
                && (mic != &mic.to_ascii_uppercase()
                    || !crate::services::identity::validate_mic(mic))
            {
                push(
                    format!("{ap}.exchange"),
                    format!("{mic:?} is not an uppercase ISO 10383 MIC"),
                );
            }
            // A let-chain rather than two nested `if`s: clippy's
            // `collapsible_if` rejects the nested form on this toolchain.
            if let Some(isin) = &a.isin
                && !isin.is_empty()
                && !crate::api_routes::lookup::is_valid_isin(isin)
            {
                push(format!("{ap}.isin"), format!("{isin:?} is not a valid ISIN"));
            }

            // One SPLIT per asset per UTC calendar day, and the check has to happen
            // here rather than at `apply`: `uq_split_asset_date` is a partial unique
            // index on `(asset_id, (date AT TIME ZONE 'UTC')::date) WHERE type =
            // 'SPLIT'`, `apply` inserts plainly, and the second row of a pair raises
            // `23505 unique_violation` — which `classify` maps to `Other`, so the
            // caller got a `500` for a row in their own file, after `preview` had
            // already said the bundle was fine. The day is derived exactly the way the
            // index derives it (UTC, not the row's own offset) or the two would
            // disagree about what "the same day" means.
            //
            // It fails safe today — the whole restore is one SERIALIZABLE transaction,
            // so the `23505` rolls back every row the bundle had already written — and
            // that property is kept, not relied upon: a rollback is the right outcome
            // for a bundle that cannot be applied, but it is not an answer to give a
            // user who asked a question `collect` was able to answer.
            let mut split_days: std::collections::HashSet<chrono::NaiveDate> =
                std::collections::HashSet::new();

            for (ti, t) in a.transactions.iter().enumerate() {
                let tp = format!("{ap}.transactions[{ti}]");
                if t.provenance_portfolio_ref.is_empty() {
                    push(format!("{tp}.provenance_portfolio_ref"), "must not be empty".into());
                } else if !portfolio_refs.contains(t.provenance_portfolio_ref.as_str()) {
                    push(
                        format!("{tp}.provenance_portfolio_ref"),
                        format!("{:?} is not a portfolio ref in this bundle", t.provenance_portfolio_ref),
                    );
                }
                if !KNOWN_TRANSACTION_TYPES.contains(&t.r#type.as_str()) {
                    push(format!("{tp}.type"),
                        format!("{:?} is not one of {:?}", t.r#type, KNOWN_TRANSACTION_TYPES));
                }
                for (field, value) in [("quantity", &t.quantity), ("price", &t.price), ("fee", &t.fee)] {
                    // `from_str_exact` alone was not enough: it accepts any scale, so a
                    // bundle could carry a 20-digit fraction that `strict_decimal_json`
                    // refuses on `POST /api/transactions`. Two money write paths with two
                    // rules is how a value enters the database that the ordinary API can
                    // never write or rewrite. The grammar stays as it was — `+0` is a price
                    // a bundle may really carry, and `restore.rs` writes the string verbatim
                    // — and the **scale** now matches the API's.
                    let parsed = match rust_decimal::Decimal::from_str_exact(value) {
                        Err(_) => {
                            push(format!("{tp}.{field}"), format!("{value:?} is not a valid decimal"));
                            continue;
                        }
                        Ok(d) => d,
                    };
                    if parsed.scale() > crate::db_types::MAX_DECIMAL_SCALE as u32 {
                        push(
                            format!("{tp}.{field}"),
                            format!(
                                "{value:?} carries more than {} fractional digits, which the API's own money rule refuses",
                                crate::db_types::MAX_DECIMAL_SCALE
                            ),
                        );
                    }
                }
                // A SPLIT is a ratio, not a trade, and the ordinary write path refuses
                // one whose quantity or price is not positive
                // (`api_routes::transactions::create_transaction`, which answers 400).
                // A restore must not accept a row the write path would reject.
                //
                // The impact of not checking is silent rather than corrupting —
                // `tax_engine::replay` guards `tx_qty > 0 && denominator > 0`, so a
                // zero or negative SPLIT is a no-op on the lots — which is exactly why
                // it belongs here: nothing downstream would ever report it. Only rows
                // that parsed are compared, so a non-decimal is reported once, as the
                // parse failure it is.
                if t.r#type == "SPLIT" {
                    for (field, value) in [("quantity", &t.quantity), ("price", &t.price)] {
                        if let Ok(d) = rust_decimal::Decimal::from_str_exact(value)
                            && d <= rust_decimal::Decimal::ZERO
                        {
                            push(format!("{tp}.{field}"),
                                format!("{value:?} must be greater than zero for a SPLIT"));
                        }
                    }
                }
                match chrono::DateTime::parse_from_rfc3339(&t.date) {
                    Ok(dt) => {
                        let day = dt.date_naive();
                        let min = chrono::NaiveDate::from_ymd_opt(1900, 1, 1).unwrap();
                        let max = chrono::NaiveDate::from_ymd_opt(2100, 1, 1).unwrap();
                        if day < min || day > max {
                            push(format!("{tp}.date"),
                                format!("{:?} is outside the supported range 1900-01-01 to 2100-01-01", t.date));
                        }
                        if t.r#type == "SPLIT" {
                            let utc_day = dt.with_timezone(&chrono::Utc).date_naive();
                            if !split_days.insert(utc_day) {
                                push(format!("{tp}.date"), format!(
                                    "{:?} is a second SPLIT for this asset on {utc_day}; \
                                     one asset may hold at most one split per UTC day, \
                                     so the second would be rejected on restore",
                                    t.date));
                            }
                        }
                    }
                    Err(_) => push(format!("{tp}.date"),
                        format!("{:?} is not an RFC 3339 UTC datetime such as 2024-01-15T00:00:00Z", t.date)),
                }
            }
        }
    }

    for (i, price) in bundle.prices.iter().enumerate() {
        let pp = format!("prices[{i}]");
        if price.symbol.trim().is_empty() {
            push(format!("{pp}.symbol"), "must not be empty".into());
        }
        if chrono::NaiveDate::parse_from_str(&price.date, "%Y-%m-%d").is_err() {
            push(format!("{pp}.date"), format!("{:?} is not a date in YYYY-MM-DD form", price.date));
        }
        if rust_decimal::Decimal::from_str_exact(&price.close_price).is_err() {
            push(format!("{pp}.close_price"), format!("{:?} is not a valid decimal", price.close_price));
        }
    }

    (errors, truncated)
}

fn is_rfc3339(value: &str) -> bool {
    chrono::DateTime::parse_from_rfc3339(value).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(portfolios: Vec<BundlePortfolio>) -> Bundle {
        Bundle {
            format: FORMAT_TAG.to_string(),
            schema_version: 1,
            created_at: "2026-11-13T00:00:00Z".to_string(),
            portfolios,
            prices: vec![],
        }
    }

    /// The flag gates writes to a restored portfolio's price history, so the accepted
    /// set matters: an operator who writes `on` or `enabled` is told off by `main`, and
    /// the parse itself must stay the single source of that rule.
    #[test]
    fn price_restore_is_on_only_for_the_accepted_spellings() {
        let with = |v: Option<&str>| {
            BackupConfig::from_env_with(&|key| {
                if key == "BACKUP_ALLOW_PRICE_RESTORE" {
                    v.map(|s| s.to_string())
                } else {
                    None
                }
            })
            .allow_price_restore
        };

        assert!(!with(None), "unset is off");
        assert!(!with(Some("")), "empty is off");
        for on in ["1", "true", "yes", "TRUE", "Yes", " 1 ", "\ttrue\n"] {
            assert!(with(Some(on)), "{on:?} should mean on");
        }
        // Spellings that do not mean on. `0`/`false`/`no` are the accepted way to say
        // off; the rest mean nothing to this build. Both fail closed, and `main`
        // warns only about the second group.
        for off in ["0", "false", "no", "on", "y", "enabled", "2", "truest"] {
            assert!(!with(Some(off)), "{off:?} must not mean on");
        }
        assert!(
            !BackupConfig::default().allow_price_restore,
            "Default is off"
        );
    }

    #[test]
    fn is_on_and_from_env_with_agree_on_every_spelling() {
        // `from_env_with` decides the flag from `is_on`; if the two diverged, the
        // config would not mean what the environment says it means.
        for raw in ["1", "true", "yes", " TRUE ", "0", "on", "", "  "] {
            assert_eq!(
                BackupConfig::is_on(raw),
                BackupConfig::from_env_with(&|_| Some(raw.to_string())).allow_price_restore,
                "{raw:?} parsed two ways"
            );
        }
    }

    /// `main` warns about a value in neither set and stays silent about a value in
    /// one of them. `0` is a decision, not a typo: a WARN that fires on it trains
    /// operators to skim past the warning that the flag is **on**.
    #[test]
    fn only_a_value_in_neither_set_is_unrecognised() {
        for raw in ["1", "true", "yes", " TRUE ", "0", "false", "no", " NO ", " 0 "] {
            assert!(
                BackupConfig::is_recognised(raw),
                "{raw:?} is an accepted spelling and must not be warned about"
            );
            assert_ne!(
                BackupConfig::is_on(raw),
                BackupConfig::is_off(raw),
                "{raw:?} must mean exactly one of on or off"
            );
        }
        // Including `off`: it is not the mirror of `yes`, so it means nothing here,
        // and the operator gets told the accepted spellings rather than believing a
        // value took effect. Fails closed, and says so.
        for raw in ["", "  ", "on", "off", "y", "enabled", "2", "truest"] {
            assert!(
                !BackupConfig::is_recognised(raw),
                "{raw:?} means nothing, so main must warn about it"
            );
            assert!(!BackupConfig::is_on(raw), "{raw:?} must not mean on");
        }
    }

    #[test]
    fn accepted_versions_are_exactly_v1_v2_and_v3() {
        assert_eq!(ACCEPTED_VERSIONS, &[1, 2, 3]);
        assert_eq!(FORMAT_TAG, "portfolio-prism-backup");
    }

    #[test]
    fn row_count_counts_every_level() {
        let b = bundle(vec![BundlePortfolio {
            bundle_ref: "p1".into(),
            name: "Main".into(),
            description: None,
            currency: "USD".into(),
            base_currency: "USD".into(),
            assets: vec![
                BundleAsset {
                    bundle_ref: "a1".into(),
                    symbol: "AAPL".into(),
                    name: "Apple".into(),
                    asset_type: "STOCK".into(),
                    sector: None,
                    currency: "USD".into(),
                    isin: None,
                    exchange: None,
                    transactions: vec![BundleTransaction {
                        r#type: "BUY".into(),
                        quantity: "1".into(),
                        price: "1".into(),
                        fee: "0".into(),
                        date: "2024-01-01T00:00:00Z".into(),
                        provenance_portfolio_ref: "p1".into(),
                    }],
                },
                BundleAsset {
                    bundle_ref: "a2".into(),
                    symbol: "MSFT".into(),
                    name: "Microsoft".into(),
                    asset_type: "STOCK".into(),
                    sector: None,
                    currency: "USD".into(),
                    isin: None,
                    exchange: None,
                    transactions: vec![],
                },
            ],
        }]);
        // 1 portfolio + 2 assets + 1 transaction
        assert_eq!(row_count(&b), 4);
    }

    /// The rows a restore writes into `asset_prices` count toward the same ceiling as
    /// the caller's own rows. Excluding them is what let a bundle under the cap drive
    /// ~120k `INSERT`s inside one transaction — long enough to hold that connection and
    /// the locks those rows take while every concurrent request waited for a connection.
    #[test]
    fn price_rows_count_toward_the_row_ceiling() {
        let mut b = bundle(vec![port("p1", vec![asset("a1", vec![])])]);
        assert_eq!(row_count(&b), 2, "1 portfolio + 1 asset, no prices yet");

        b.prices.push(BundlePrice {
            symbol: "AAPL".into(),
            date: "2024-01-01".into(),
            close_price: "150.00".into(),
        });
        assert_eq!(row_count(&b), 3, "the price row is a row the restore must write");
    }

    /// The ceiling itself, on both sides, filled with the rows that are easiest to
    /// carry in bulk: prices. Exactly the cap is not over it; one row more is, and the
    /// error names the number so the UI can say what to trim.
    #[test]
    fn the_row_ceiling_is_exact_and_includes_the_price_section() {
        // 1 portfolio + 1 asset + 1 transaction = 3 owned rows, so the price section
        // fills the rest of the ceiling exactly.
        let with_prices = |prices: usize| -> Bundle {
            let mut b = bundle(vec![port("p1", vec![asset("a1", vec![
                tx("", "BUY", "1", "1", "2024-01-15T00:00:00Z"),
            ])])]);
            b.prices = (0..prices)
                .map(|i| BundlePrice {
                    symbol: "AAPL".into(),
                    // Every combination here is a real day; the cap does not care
                    // whether two rows share one, and neither does the restore.
                    date: format!("2024-{:02}-{:02}", (i % 12) + 1, (i % 28) + 1),
                    close_price: "1".into(),
                })
                .collect();
            b
        };

        let at = with_prices(MAX_BUNDLE_ROWS - 3);
        assert_eq!(row_count(&at), MAX_BUNDLE_ROWS);
        assert_eq!(
            validate(&at),
            Vec::<ValidationError>::new(),
            "exactly at the ceiling is not over it"
        );

        let over = with_prices(MAX_BUNDLE_ROWS - 2);
        assert_eq!(row_count(&over), MAX_BUNDLE_ROWS + 1);
        let errs = validate(&over);
        assert!(
            errs.iter().any(|e| e.reason.contains("row limit")),
            "one row over the ceiling must name it: {errs:?}"
        );
    }

    /// The ceiling counts what a **fan-out** writes, not what the file holds. This is
    /// the bundle the flat count let through: 5,000 portfolios each holding one asset
    /// labelled `AAA`, and 40,000 `(AAA, date)` closes — 50,000 bundle rows,
    /// exactly at the cap, and 200,000,000 `asset_prices` rows to write inside one
    /// `SERIALIZABLE` transaction. `validate` must refuse it on the way in.
    #[test]
    fn a_price_section_that_fans_out_over_the_cap_is_refused() {
        let portfolios: Vec<BundlePortfolio> = (0..5_000)
            .map(|i| port(&format!("p{i}"), vec![asset_sym(&format!("a{i}"), "AAA")]))
            .collect();
        let mut b = bundle(portfolios);
        let owned = row_count(&b);
        assert_eq!(owned, 10_000, "5,000 portfolios + 5,000 assets");

        b.prices = (0..MAX_BUNDLE_ROWS - owned)
            .map(|i| BundlePrice {
                symbol: "AAA".into(),
                date: format!("2024-{:02}-{:02}", (i % 12) + 1, (i % 28) + 1),
                close_price: "1".into(),
            })
            .collect();

        // The arithmetic the old price term did, stated out loud: it lands exactly on
        // the ceiling, so this bundle passed validation and then wrote 5,000 rows per
        // price row.
        assert_eq!(
            owned + b.prices.len(),
            MAX_BUNDLE_ROWS,
            "the flat count is exactly at the cap, so it would have been accepted"
        );
        assert_eq!(
            row_count(&b),
            owned + b.prices.len() * 5_000,
            "every price row is written once per asset holding `AAA`"
        );

        let errs = validate(&b);
        assert!(
            errs.iter().any(|e| e.reason.contains("row limit")),
            "a fan-out over the ceiling must be refused by validation: {errs:?}"
        );
    }

    #[test]
    fn an_empty_prices_section_is_not_serialised() {
        let json = serde_json::to_string(&bundle(vec![])).unwrap();
        assert!(
            !json.contains("\"prices\""),
            "an absent price section must not appear as an empty array: {json}"
        );
    }

    #[test]
    fn an_unknown_field_is_rejected_rather_than_ignored() {
        // Review Focus #1: a hand-edited bundle must not be able to smuggle a
        // database id in, so unknown keys are an error, not a shrug.
        let raw = r#"{"format":"portfolio-prism-backup","schema_version":1,
            "created_at":"2026-11-13T00:00:00Z","portfolios":[],"prices":[],"id":7}"#;
        assert!(serde_json::from_str::<Bundle>(raw).is_err());
    }

    #[test]
    fn an_unknown_field_nested_in_a_portfolio_is_rejected() {
        // The root guard is not enough: `deny_unknown_fields` must hold on the
        // nested structs too, or a hand-edited bundle could smuggle a database
        // id into a portfolio row while the root stays clean.
        let raw = r#"{"format":"portfolio-prism-backup","schema_version":1,
            "created_at":"2026-11-13T00:00:00Z","portfolios":[
            {"ref":"p1","name":"Main","description":null,"currency":"USD",
             "base_currency":"USD","assets":[],"id":7}]}"#;
        let err = serde_json::from_str::<Bundle>(raw)
            .expect_err("an extra `id` on a nested portfolio must be rejected");
        // Naming the field proves `deny_unknown_fields` fired, not that the
        // fixture was malformed for some other reason.
        assert!(
            err.to_string().contains("unknown field"),
            "expected an unknown-field error, got: {err}"
        );
    }

    fn tx(_path: &str, kind: &str, qty: &str, price: &str, date: &str) -> BundleTransaction {
        BundleTransaction {
            r#type: kind.into(),
            quantity: qty.into(),
            price: price.into(),
            fee: "0".into(),
            date: date.into(),
            provenance_portfolio_ref: "p1".into(),
        }
    }

    fn asset(r: &str, txs: Vec<BundleTransaction>) -> BundleAsset {
        BundleAsset {
            bundle_ref: r.into(),
            symbol: "AAPL".into(),
            name: "Apple".into(),
            asset_type: "STOCK".into(),
            sector: None,
            currency: "USD".into(),
            isin: None,
            exchange: None,
            transactions: txs,
        }
    }

    /// `asset` with the symbol chosen by the caller. `asset` hard-codes `AAPL`, so any two
    /// assets built with it are already a duplicated symbol inside one portfolio — which
    /// `validate` now refuses. Tests that want two distinct assets use this and say so.
    fn asset_sym(r: &str, symbol: &str) -> BundleAsset {
        BundleAsset { symbol: symbol.into(), ..asset(r, vec![]) }
    }

    fn port(r: &str, assets: Vec<BundleAsset>) -> BundlePortfolio {
        BundlePortfolio {
            bundle_ref: r.into(),
            name: "Main".into(),
            description: None,
            currency: "USD".into(),
            base_currency: "USD".into(),
            assets,
        }
    }

    #[test]
    fn a_well_formed_bundle_has_no_errors() {
        let b = bundle(vec![port("p1", vec![asset("a1", vec![
            tx("", "BUY", "10.0", "150.00", "2024-01-15T00:00:00Z"),
        ])])]);
        assert_eq!(validate(&b), Vec::<ValidationError>::new());
    }

    #[test]
    fn a_bundle_with_no_portfolios_is_rejected() {
        // Review Focus #5: an empty bundle is the one thing a user will restore
        // that must never succeed under `replace`.
        let errs = validate(&bundle(vec![]));
        assert!(errs.iter().any(|e| e.path == "portfolios"
            && e.reason.contains("at least one portfolio")));
    }

    #[test]
    fn a_non_decimal_price_names_its_path() {
        let b = bundle(vec![port("p1", vec![asset("a1", vec![
            tx("", "BUY", "10.0", "not-a-number", "2024-01-15T00:00:00Z"),
        ])])]);
        let errs = validate(&b);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert_eq!(errs[0].path, "portfolios[0].assets[0].transactions[0].price");
        assert!(errs[0].reason.contains("not a valid decimal"));
    }

    #[test]
    fn a_transaction_date_outside_the_supported_range_is_rejected() {
        // The same range `create_transaction` enforces (transactions.rs:223-229).
        // A restore must not accept a row the ordinary write path would refuse.
        let b = bundle(vec![port("p1", vec![asset("a1", vec![
            tx("", "BUY", "10.0", "150.00", "1899-01-01T00:00:00Z"),
        ])])]);
        let errs = validate(&b);
        assert!(errs.iter().any(|e| e.reason.contains("outside the supported range")), "{errs:?}");
    }

    #[test]
    fn a_transaction_date_must_be_rfc3339_not_a_bare_date() {
        // Storage is DateTime<Utc> (models.rs:35). Accepting "2024-01-15" here
        // would mean two accepted spellings for one column.
        let b = bundle(vec![port("p1", vec![asset("a1", vec![
            tx("", "BUY", "10.0", "150.00", "2024-01-15"),
        ])])]);
        let errs = validate(&b);
        assert!(errs.iter().any(|e| e.reason.contains("RFC 3339")), "{errs:?}");
    }

    #[test]
    fn a_price_date_must_be_a_plain_date() {
        let mut b = bundle(vec![port("p1", vec![])]);
        b.prices.push(BundlePrice {
            symbol: "AAPL".into(),
            date: "2024-01-15T00:00:00Z".into(),
            close_price: "150.00".into(),
        });
        let errs = validate(&b);
        assert!(errs.iter().any(|e| e.path == "prices[0].date"), "{errs:?}");
    }

    #[test]
    fn an_unknown_asset_type_or_transaction_type_is_rejected() {
        // Values from outside the app's vocabulary. `CRYPTO` and `MUTUAL_FUND` used to
        // be the examples here, which is how the set that refused them survived: a
        // test that asserts the app's own asset types are invalid cannot fail.
        let mut a = asset("a1", vec![tx("", "BUY", "1.0", "1.0", "2024-01-15T00:00:00Z")]);
        a.asset_type = "ROTTEN".into();
        let errs = validate(&bundle(vec![port("p1", vec![a])]));
        assert!(errs.iter().any(|e| e.path.ends_with(".asset_type")
            && e.reason.contains("is not one of")), "{errs:?}");

        let b = bundle(vec![port("p1", vec![asset("a1", vec![
            tx("", "SHORT", "1.0", "1.0", "2024-01-15T00:00:00Z"),
        ])])]);
        let errs = validate(&b);
        assert!(errs.iter().any(|e| e.path.ends_with(".transactions[0].type")
            && e.reason.contains("is not one of")), "{errs:?}");
    }

    /// Every asset type the application can produce must validate, because export
    /// copies `asset_type` out of the database without checking it: a type the app
    /// writes and restore refuses is a file the user cannot restore.
    #[test]
    fn every_asset_type_the_app_can_produce_validates() {
        for kind in ["STOCK", "CRYPTO", "ETF", "MUTUAL_FUND"] {
            let mut a = asset("a1", vec![]);
            a.asset_type = kind.into();
            assert_eq!(
                validate(&bundle(vec![port("p1", vec![a])])),
                Vec::<ValidationError>::new(),
                "{kind} is produced by the app (frontend/src/types.ts, lookup.rs) and must restore"
            );
        }
        // The set is the app's vocabulary and nothing else: `FUND`, `BOND` and `CASH`
        // were listed here while nothing could produce them, which is the half of the
        // bug this constant now fixes.
        assert_eq!(KNOWN_ASSET_TYPES, ["STOCK", "CRYPTO", "ETF", "MUTUAL_FUND"]);
        assert_eq!(KNOWN_TRANSACTION_TYPES, ["BUY", "SELL", "SPLIT"]);
    }

    /// The venue has a vocabulary and a spelling, and `assets.exchange` enforces the
    /// spelling with a `CHECK`. `collect` refuses both mistakes by path so an upload is
    /// a `422` rather than a `500` from the constraint, and names the value it refused.
    #[test]
    fn a_venue_must_be_an_uppercase_known_mic() {
        let with_mic = |mic: Option<&str>| {
            let mut a = asset("a1", vec![]);
            a.exchange = mic.map(str::to_string);
            validate(&bundle(vec![port("p1", vec![a])]))
        };

        assert_eq!(with_mic(None), Vec::<ValidationError>::new(), "no venue is legal");
        assert_eq!(with_mic(Some("XETR")), Vec::<ValidationError>::new());
        for bad in ["xetr", "Xetr", "ZZZZ", ""] {
            let errs = with_mic(Some(bad));
            assert_eq!(errs.len(), 1, "{bad:?} -> {errs:?}");
            assert_eq!(errs[0].path, "portfolios[0].assets[0].exchange");
            assert!(
                errs[0].reason.contains(&format!("{bad:?}")),
                "the refused value is named: {errs:?}"
            );
        }
    }

    /// A SPLIT is a ratio, and the ordinary write path refuses one whose quantity or
    /// price is not positive (`api_routes::transactions.rs`). Both boundaries, on both
    /// fields, plus the positive controls that keep the rule from being `<= 0` widened
    /// to "everything".
    #[test]
    fn a_split_must_have_a_positive_quantity_and_price() {
        let split = |qty: &str, price: &str| {
            validate(&bundle(vec![port("p1", vec![asset("a1", vec![
                tx("", "SPLIT", qty, price, "2024-01-15T00:00:00Z"),
            ])])]))
        };

        for (qty, price, field) in [
            ("0", "2", "quantity"),
            ("-1", "2", "quantity"),
            ("0.0", "2", "quantity"),
            ("2", "0", "price"),
            ("2", "-0.5", "price"),
        ] {
            let errs = split(qty, price);
            assert_eq!(errs.len(), 1, "{qty} : {price} -> {errs:?}");
            assert!(
                errs[0].path.ends_with(format!(".transactions[0].{field}").as_str()),
                "{qty} : {price} -> {errs:?}"
            );
            assert!(errs[0].reason.contains("greater than zero"), "{errs:?}");
        }

        // Positive controls: a real ratio, including a fractional one (a reverse
        // split), and a zero *fee*, which the write path stores for every SPLIT.
        for (qty, price) in [("2", "1"), ("0.5", "1"), ("1", "3") ] {
            assert_eq!(split(qty, price), Vec::<ValidationError>::new(), "{qty} : {price}");
        }

        // A BUY is not a ratio and is not held to the rule: a zero-quantity BUY is
        // what the write path calls a no-op, not a refusal.
        assert_eq!(
            validate(&bundle(vec![port("p1", vec![asset("a1", vec![
                tx("", "BUY", "0", "0", "2024-01-15T00:00:00Z"),
            ])])])),
            Vec::<ValidationError>::new()
        );

        // A non-decimal is reported once, as the parse failure it is, not twice.
        let errs = split("abc", "1");
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(errs[0].reason.contains("not a valid decimal"), "{errs:?}");
    }

    #[test]
    fn duplicate_refs_are_rejected_naming_both_paths() {
        // Review Focus #1: a colliding ref must not silently link to whichever
        // row the map happened to see last.
        let b = bundle(vec![port("p1", vec![asset("a1", vec![])]), port("p1", vec![])]);
        let errs = validate(&b);
        assert!(errs.iter().any(|e| e.reason.contains("duplicate ref")), "{errs:?}");
    }

    #[test]
    fn a_duplicate_symbol_in_one_portfolio_is_rejected_naming_the_asset() {
        // Two assets, one portfolio, one symbol. Before `uq_assets_portfolio_symbol` this
        // bundle restored and left a split cost basis; now it restores and dies mid-transaction
        // on a raw index violation, which is a 500 for a bad upload. Validation is where a
        // bundle gets a path and a reason; the index stays as the backstop for everything that
        // writes to the database without going through validation.
        let b = bundle(vec![port(
            "p1",
            vec![asset_sym("a1", "MSFT"), asset_sym("a2", "MSFT")],
        )]);
        let errs = validate(&b);
        assert!(
            errs.iter().any(|e| e.path == "portfolios[0].assets[1]"
                && e.reason.contains("duplicate symbol")
                && e.reason.contains("MSFT")),
            "{errs:?}"
        );
    }

    #[test]
    fn a_duplicate_symbol_is_compared_case_insensitively_to_match_the_index() {
        // The index is on `upper(symbol)` and `restore` inserts the symbol verbatim, so
        // `msft` beside `MSFT` is the same collision as far as Postgres is concerned. A
        // case-sensitive check here would pass the bundle and take the violation on the insert.
        let b = bundle(vec![port(
            "p1",
            vec![asset_sym("a1", "MSFT"), asset_sym("a2", "msft")],
        )]);
        assert!(
            validate(&b).iter().any(|e| e.reason.contains("duplicate symbol")),
            "a case variant is the same symbol to the index"
        );
    }

    #[test]
    fn the_same_symbol_in_two_portfolios_is_not_a_duplicate() {
        // The rule is per portfolio, and this is the case that would make a bundle-wide rule
        // wrong: holding one security in a taxable account and a wrapper is ordinary, not
        // damage. A bundle-wide symbol set passes every other test in this module and refuses
        // a perfectly good backup.
        let b = bundle(vec![
            port("p1", vec![asset_sym("a1", "MSFT")]),
            port("p2", vec![asset_sym("a2", "MSFT")]),
        ]);
        assert!(validate(&b).is_empty(), "{:?}", validate(&b));
    }

    #[test]
    fn a_duplicate_asset_ref_across_portfolios_is_rejected() {
        // Refs are bundle-local labels and the label namespace is bundle-wide, not
        // per-portfolio: two `a1`s make "the asset labelled a1" name two rows, which
        // is what a label must never do. A per-portfolio set would accept a bundle
        // whose labels collide.
        let b = bundle(vec![
            port("p1", vec![asset("a1", vec![])]),
            port("p2", vec![asset("a1", vec![])]),
        ]);
        let errs = validate(&b);
        assert!(errs.iter().any(|e| e.path == "portfolios[1].assets[0]"
            && e.reason.contains("duplicate ref")), "{errs:?}");
    }

    #[test]
    fn a_portfolio_ref_colliding_with_an_asset_ref_is_rejected() {
        // One namespace, one rule: portfolio refs and asset refs are both
        // bundle-local labels, so a portfolio ref equal to an asset ref is the same
        // collision as two portfolios sharing one.
        let b = bundle(vec![port("x", vec![asset("x", vec![])])]);
        let errs = validate(&b);
        assert!(errs.iter().any(|e| e.path == "portfolios[0].assets[0]"
            && e.reason.contains("duplicate ref")), "{errs:?}");
    }

    #[test]
    fn an_empty_asset_list_is_allowed_but_an_empty_transaction_list_is_too() {
        // A portfolio with no assets is legal (you can create one in the UI), so
        // a bundle may carry one. Same for an asset with no transactions.
        assert_eq!(validate(&bundle(vec![port("p1", vec![])])), Vec::new());
        assert_eq!(validate(&bundle(vec![port("p1", vec![asset("a1", vec![])])])), Vec::new());
    }

    #[test]
    fn a_newer_schema_version_is_refused_naming_the_accepted_set() {
        // Review Focus #2.
        let mut b = bundle(vec![port("p1", vec![])]);
        b.schema_version = 4;
        let raw = serde_json::to_vec(&b).unwrap();
        match parse_and_validate(&raw) {
            Err(BundleError::UnsupportedVersion { found: 4 }) => {}
            other => panic!("expected UnsupportedVersion, got {other:?}"),
        }
    }

    #[test]
    fn a_file_that_is_not_a_bundle_is_not_a_bundle_error() {
        let raw = br#"{"format":"something-else","schema_version":1,
            "created_at":"x","portfolios":[]}"#;
        assert!(matches!(parse_and_validate(raw), Err(BundleError::NotABundle)));
    }

    #[test]
    fn unparseable_input_is_reported_not_panicked() {
        // Review Focus #4.
        assert!(matches!(parse_and_validate(b"not json at all"),
            Err(BundleError::Unparseable(_))));
        assert!(matches!(parse_and_validate(&[0xff, 0xfe, 0x00]),
            Err(BundleError::Unparseable(_))));
    }

    #[test]
    fn a_bundle_over_the_byte_limit_is_refused_before_it_is_parsed() {
        // Tasks 4-6 cap the upload per route when they open the `Data` stream, so
        // this check is unreachable over HTTP — and it stays, because
        // `parse_and_validate` is not the function that gets to trust its caller.
        // It runs before parsing, so the bytes need not be JSON.
        let over = vec![b'x'; MAX_BUNDLE_BYTES + 1];
        match parse_and_validate(&over) {
            Err(BundleError::Invalid(errors, false)) => {
                assert!(errors[0].reason.contains("over the"), "{errors:?}");
            }
            other => panic!("expected the byte-limit Invalid, got {other:?}"),
        }

        // The boundary is `>`, not `>=`: exactly the limit is not over it, so these
        // bytes fall through to the parser and fail as what they are.
        let exact = vec![b'x'; MAX_BUNDLE_BYTES];
        assert!(matches!(parse_and_validate(&exact), Err(BundleError::Unparseable(_))));
    }

    #[test]
    fn errors_are_capped_at_twenty_and_flagged_as_truncated() {
        let bad = |n: usize| -> Vec<BundleTransaction> {
            (0..n).map(|_| tx("", "BUY", "n", "1", "2024-01-15T00:00:00Z")).collect()
        };

        // 25 bad decimals: the report is capped and says it is incomplete.
        let (errs, truncated) = collect(&bundle(vec![port("p1", vec![asset("a1", bad(25))])]));
        assert_eq!(errs.len(), MAX_REPORTED_ERRORS);
        assert!(truncated, "25 errors exceed the cap, so the report must say so");

        // A report under the cap claims no truncation, so the flag is not vacuous.
        let (errs, truncated) = collect(&bundle(vec![port("p1", vec![asset("a1", bad(2))])]));
        assert_eq!(errs.len(), 2);
        assert!(!truncated, "a report under the cap must not claim truncation");

        // `parse_and_validate` must carry the real flag into the error it returns.
        let raw = serde_json::to_vec(&bundle(vec![port("p1", vec![asset("a1", bad(25))])])).unwrap();
        match parse_and_validate(&raw) {
            Err(BundleError::Invalid(errs, true)) => assert_eq!(errs.len(), MAX_REPORTED_ERRORS),
            other => panic!("expected Invalid(_, true), got {other:?}"),
        }
    }
}
