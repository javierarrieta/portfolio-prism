//! Asset identity: an ISIN plus a venue, and the venue's mapping to a provider's dialect.

use std::collections::HashMap;
use std::time::Duration;

use sqlx::PgPool;

/// ISO 10383 venues this deployment's statements can produce, mapped to OpenFIGI's
/// `exchCode`. Hand-checked from OpenFIGI's published exchange-code list
/// (openfigi.com/about/exchange-codes) rather than generated: `/filter` is rate-limited to
/// 5 requests/minute anonymous, and a generator would be limited by the table it feeds.
///
/// A wrong row here produces `UnknownSymbol` (loud) or, worse, a different listing. The UI
/// shows the resolved symbol before anything is written, which is what catches the second.
const MIC_TO_EXCH_CODE: &[(&str, &str)] = &[
    ("XETR", "GY"),   // Xetra
    ("XFRA", "GF"),   // Frankfurt
    ("XSTU", "GS"),   // Stuttgart
    ("XMUN", "GM"),   // Munich
    ("XHAM", "HM"),   // Hamburg
    ("XBER", "GB"),   // Berlin
    ("XDUS", "GD"),   // Düsseldorf
    ("XHAN", "HA"),   // Hanover
    ("XWBO", "AV"),   // Vienna
    ("XSWX", "SW"),   // SIX Swiss
    ("XPAR", "FP"),   // Euronext Paris
    ("XAMS", "NA"),   // Euronext Amsterdam
    ("XBRU", "BB"),   // Euronext Brussels
    ("XLIS", "PL"),   // Euronext Lisbon
    ("XMIL", "IM"),   // Borsa Italiana
    ("XOSL", "NO"),   // Oslo
    ("XSTO", "SS"),   // Stockholm
    ("XCSE", "DC"),   // Copenhagen
    ("XHEL", "FH"),   // Helsinki
    ("XICE", "IC"),   // Iceland
    ("XLON", "LN"),   // London
    ("XMAD", "SM"),   // Madrid
    ("XWAR", "PW"),   // Warsaw
    ("XPRA", "CP"),   // Prague
    ("XBUD", "HB"),   // Budapest
    ("XATH", "GA"),   // Athens
    ("XDUB", "ID"),   // Dublin
    ("XTAE", "IT"),   // Tel Aviv
    ("XTKS", "JT"),   // Tokyo
    ("XHKG", "HK"),   // Hong Kong
    ("XASX", "AU"),   // Australia
    ("XTSE", "CT"),   // Toronto
    ("XNYS", "US"),   // NYSE
    ("XNAS", "US"),   // Nasdaq — same composite `US` code as NYSE; see `exch_code_for`
    ("ARCX", "US"),   // NYSE Arca
];

/// Yahoo Finance's exchange suffix for the same venues — the dialect a `provider_symbol` is
/// written in, and the only place that dialect is spelled. Yahoo keys its suffixes by
/// exchange, so this table mirrors [`MIC_TO_EXCH_CODE`] row for row, and a test asserts the
/// two cover the same MICs: a venue that could select a listing but not be spelled would
/// silently fall back to a bare ticker, which is the ambiguity this slice removes.
///
/// The empty suffix is not a missing value. Yahoo writes a US listing as `AAPL`, with no
/// venue on it at all.
const MIC_TO_YAHOO_SUFFIX: &[(&str, &str)] = &[
    ("XETR", ".DE"), // Xetra
    ("XFRA", ".F"),  // Frankfurt
    ("XSTU", ".SG"), // Stuttgart
    ("XMUN", ".MU"), // Munich
    ("XHAM", ".HM"), // Hamburg
    ("XBER", ".BE"), // Berlin
    ("XDUS", ".DU"), // Düsseldorf
    ("XHAN", ".HA"), // Hanover
    ("XWBO", ".VI"), // Vienna
    ("XSWX", ".SW"), // SIX Swiss
    ("XPAR", ".PA"), // Euronext Paris
    ("XAMS", ".AS"), // Euronext Amsterdam
    ("XBRU", ".BR"), // Euronext Brussels
    ("XLIS", ".LS"), // Euronext Lisbon
    ("XMIL", ".MI"), // Borsa Italiana
    ("XOSL", ".OL"), // Oslo
    ("XSTO", ".ST"), // Stockholm
    ("XCSE", ".CO"), // Copenhagen
    ("XHEL", ".HE"), // Helsinki
    ("XICE", ".IC"), // Iceland
    ("XLON", ".L"),  // London
    ("XMAD", ".MC"), // Madrid
    ("XWAR", ".WA"), // Warsaw
    ("XPRA", ".PR"), // Prague
    ("XBUD", ".BD"), // Budapest
    ("XATH", ".AT"), // Athens
    ("XDUB", ".IR"), // Dublin
    ("XTAE", ".TA"), // Tel Aviv
    ("XTKS", ".T"),  // Tokyo
    ("XHKG", ".HK"), // Hong Kong
    ("XASX", ".AX"), // Australia
    ("XTSE", ".TO"), // Toronto
    ("XNYS", ""),    // NYSE
    ("XNAS", ""),    // Nasdaq
    ("ARCX", ""),    // NYSE Arca
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicError {
    /// Not a MIC this table knows. A 400, not a 500.
    Unknown,
}

/// Uppercase and trim, then check membership. `Ok(None)` for an empty string: a statement
/// may not carry a venue, and an asset with no ISIN has nothing to resolve from anyway.
pub fn normalise_mic(raw: &str) -> Result<Option<String>, MicError> {
    let upper = raw.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return Ok(None);
    }
    if !validate_mic(&upper) {
        return Err(MicError::Unknown);
    }
    Ok(Some(upper))
}

pub fn validate_mic(mic: &str) -> bool {
    MIC_TO_EXCH_CODE.iter().any(|(m, _)| *m == mic)
}

/// The OpenFIGI exchange code for a MIC. `None` when the MIC is not in the table — the
/// caller decides whether that is a refusal (write path) or `UnknownSymbol` (read path).
pub fn exch_code_for(mic: &str) -> Option<&'static str> {
    MIC_TO_EXCH_CODE
        .iter()
        .find(|(m, _)| *m == mic)
        .map(|(_, c)| *c)
}

/// The MIC for an OpenFIGI exchange code. `None` when the code maps to zero or more than
/// one MIC: the join is not a bijection, and `US` belongs to NYSE, Nasdaq and NYSE Arca.
/// Answering one of those would be a guess — exactly the ambiguity the candidate list exists
/// to remove, and why a `Candidate` carries this as an `Option` rather than a venue.
pub fn mic_for_exch_code(code: &str) -> Option<&'static str> {
    let mut matches = MIC_TO_EXCH_CODE.iter().filter(|(_, c)| *c == code);
    match (matches.next(), matches.next()) {
        (Some((mic, _)), None) => Some(mic),
        _ => None,
    }
}

/// Whether one provider call can price this symbol — the roadmap's "can this be priced?",
/// reduced to the three answers `classify_chart_failure` can already tell apart.
///
/// Advisory by construction: a caller may warn on `UnknownSymbol` and must ignore
/// `ProviderDown`, because "the provider had a bad minute" is not a fact about the asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priceability {
    Priced,
    UnknownSymbol,
    ProviderDown,
}

/// `get_price` is post-split and asset-keyed (`currency_service.rs:830`), so the probe runs
/// **after** the asset row exists — which is why it is a call at the end of `create_asset`,
/// not part of the resolution beside it. `PricingError` has two variants (`:374`) and the
/// split between them is exactly the one this needs: `NoData` is what
/// `classify_chart_failure` answers for a not-found envelope, `ProviderUnavailable` for a
/// provider that could not be asked.
///
/// A successful probe is not read-only: `get_price`'s `Ok` path calls `cache_price`, so the
/// close it fetched is stored and can answer the next pricing request.
pub async fn priceability(
    svc: &crate::services::currency_service::CurrencyService,
    asset_id: i64,
    symbol: &str,
    isin: Option<&str>,
    pool: &crate::db::DbPool,
) -> Priceability {
    use crate::services::currency_service::PricingError;
    match svc.get_price(asset_id, symbol, isin, pool).await {
        Ok(_) => Priceability::Priced,
        Err(PricingError::NoData) => Priceability::UnknownSymbol,
        Err(PricingError::ProviderUnavailable(_)) => Priceability::ProviderDown,
    }
}

/// One resolution request. `mic` is already normalised (§[`normalise_mic`]).
#[derive(Debug, Clone, Copy)]
pub struct ResolveQuery<'a> {
    pub isin: &'a str,
    pub mic: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub provider_symbol: String,
    pub exch_code: String,
    /// The ISO 10383 MIC for `exch_code`, when that code names exactly one MIC. `None`
    /// either for an unknown code or for an ambiguous one like `US` (NYSE, Nasdaq, Arca):
    /// a caller must not turn a guessed venue into an `AssetCreate.exchange`.
    pub mic: Option<String>,
    pub name: String,
}

/// §7's taxonomy, one variant per row. `Resolved` carries no currency: OpenFIGI returns
/// none, and slice 1a ships no adapter that could (§7, D7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveOutcome {
    Resolved {
        provider_symbol: String,
        /// The provider's bare ticker — the human label the route pre-fills, as opposed to
        /// `provider_symbol`, which is the same ticker in the venue's dialect. The two are
        /// not interchangeable: `assets.symbol` is the human label (D1) and
        /// `asset_pricing_identity.provider_symbol` is the derived spelling, so pre-filling
        /// `VWCE.DE` where the route used to answer `VWCE` stores a provider spelling as a
        /// label. `None` when the record carried no ticker.
        ticker: Option<String>,
        /// The provider's display name. `GET /api/assets/lookup` answers with it today and
        /// must keep doing so — it must not start answering with the ISIN instead.
        name: Option<String>,
        /// The provider's own security type (`"ETF"`, `"Common Stock"`, …), verbatim.
        /// Carried as data and not translated: this app's `asset_type` vocabulary is a route
        /// payload concern, so the mapping stays where the route is. Dropping it here would
        /// leave `GET /api/assets/lookup` answering `STOCK` for every instrument, because
        /// the route has no other source for it.
        security_type: Option<String>,
    },
    Ambiguous(Vec<Candidate>),
    NoUniversalId,
    UnknownSymbol,
    ProviderDown,
    RateLimited {
        retry_after: Option<Duration>,
    },
}

/// Resolution only. Pricing keeps its socket seam (`src/test_provider.rs`, enforced by
/// `check_pricing_seam.sh`): a trait mock there would bypass URL building and response
/// parsing, which is the code that actually failed.
#[async_trait::async_trait]
pub trait IdentityResolver: Send + Sync {
    /// One outcome per query, order preserved. A transport failure is per item, never a
    /// whole-batch error: one rate-limited job must not discard the items that resolved.
    async fn resolve_many(&self, batch: &[ResolveQuery<'_>]) -> Vec<ResolveOutcome>;
    /// Which dialect `provider_symbol` is written in, so the write path can key the table.
    fn provider(&self) -> &'static str;

    /// Jobs one provider request carries, so the budget can be charged in requests and
    /// not in rows. Anonymous OpenFIGI carries 10 and a keyed one carries 100, so a
    /// constant here would over-charge a keyed deployment tenfold.
    fn batch_size(&self) -> usize {
        10
    }
}

/// A resolver whose answers are supplied by the test. The analogue of
/// `offline_pricing_service`, and debug-only for the same reason `src/test_provider.rs` is:
/// a test double must not be reachable from a release build.
#[cfg(debug_assertions)]
#[derive(Debug)]
pub struct FakeResolver {
    scripted: std::collections::HashMap<String, ResolveOutcome>,
    /// Answers keyed by the exact `(isin, mic)` the caller asked about, checked before
    /// [`Self::scripted`]. One ISIN is legitimately two listings, so a test that edits a
    /// venue needs the two venues to answer differently — with a per-ISIN answer alone a
    /// handler that re-resolved nothing would look identical to one that re-resolved.
    scripted_pairs: std::collections::HashMap<(String, Option<String>), ResolveOutcome>,
    /// What an ISIN with no scripted row answers. `UnknownSymbol` unless
    /// [`FakeResolver::always`] said otherwise — a catch-all, not a literal `"*"` ISIN.
    fallback: ResolveOutcome,
    /// How many times `resolve_many` has been called. Tests use it to prove the table
    /// answered a row before the provider was asked: a resolver that was never called
    /// cannot have answered the row.
    calls: std::sync::atomic::AtomicUsize,
}

#[cfg(debug_assertions)]
impl FakeResolver {
    pub fn new(rows: Vec<(Vec<&str>, ResolveOutcome)>) -> Self {
        let mut scripted = std::collections::HashMap::new();
        for (isins, outcome) in rows {
            for isin in isins {
                scripted.insert(isin.to_string(), outcome.clone());
            }
        }
        Self {
            scripted,
            scripted_pairs: Default::default(),
            fallback: ResolveOutcome::UnknownSymbol,
            calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Answers keyed by the exact `(isin, mic)` pair, where `None` means the caller asked
    /// without naming a venue. Use this when the answer must depend on the venue; an
    /// unscripted pair falls back to [`Self::new`]'s per-ISIN rows and then to
    /// `UnknownSymbol`, so this adds a key, not a second rule.
    pub fn new_per_venue(rows: Vec<(&str, Option<&str>, ResolveOutcome)>) -> Self {
        let mut scripted_pairs = std::collections::HashMap::new();
        for (isin, mic, outcome) in rows {
            scripted_pairs.insert(
                (isin.to_string(), mic.map(str::to_string)),
                outcome.clone(),
            );
        }
        Self {
            scripted: Default::default(),
            scripted_pairs,
            fallback: ResolveOutcome::UnknownSymbol,
            calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// The same answer for every ISIN, scripted or not.
    pub fn always(outcome: ResolveOutcome) -> Self {
        Self {
            scripted: Default::default(),
            scripted_pairs: Default::default(),
            fallback: outcome,
            calls: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// How many times [`IdentityResolver::resolve_many`] has been asked, so a test can
    /// assert that a row answered from the table never reached the provider.
    pub fn calls(&self) -> usize {
        self.calls.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[cfg(debug_assertions)]
#[async_trait::async_trait]
impl IdentityResolver for FakeResolver {
    async fn resolve_many(&self, batch: &[ResolveQuery<'_>]) -> Vec<ResolveOutcome> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        batch
            .iter()
            .map(|q| {
                self.scripted_pairs
                    .get(&(q.isin.to_string(), q.mic.map(str::to_string)))
                    .cloned()
                    .or_else(|| self.scripted.get(q.isin).cloned())
                    .unwrap_or_else(|| self.fallback.clone())
            })
            .collect()
    }

    fn provider(&self) -> &'static str {
        "openfigi"
    }
}

/// The resolver a test gets when it does not ask for one: every ISIN is `ProviderDown`, the
/// honest answer for "no network here" and the one that must never fail a write (§7's
/// import column).
#[cfg(debug_assertions)]
pub fn offline_identity_resolver() -> std::sync::Arc<dyn IdentityResolver> {
    std::sync::Arc::new(FakeResolver::always(ResolveOutcome::ProviderDown))
}

const OPENFIGI_MAPPING_URL: &str = "https://api.openfigi.com/v3/mapping";

/// Ten seconds, the timeout the lookup route used to put on this host itself
/// (`api_routes/lookup.rs`), before it delegated here. A resolve that hangs is a create that
/// hangs, and the write path holds the pool while it waits.
const OPENFIGI_TIMEOUT: Duration = Duration::from_secs(10);

/// OpenFIGI's `/v3/mapping`. Batches 10 ISINs per request anonymous and 100 with a key
/// (measured 2026-12-01, §5.3), and never maps a 429 to "not found" — the habit
/// `api_routes/lookup.rs` had when it ran its own client, which turned a rate-limited
/// reimport into 300 "unknown symbol" answers.
///
/// One client, not two: the lookup route delegates here rather than keep its own (§5.1), so
/// this is the only place the request is built.
pub struct OpenFigiResolver {
    client: reqwest::Client,
    api_key: Option<String>,
}

impl OpenFigiResolver {
    pub const MAX_JOBS_ANONYMOUS: usize = 10;
    pub const MAX_JOBS_WITH_KEY: usize = 100;

    pub fn new(api_key: Option<String>) -> Self {
        Self {
            client: reqwest::Client::new(),
            api_key,
        }
    }

    /// Jobs per request. Anonymous is the default because that is what the deployment is
    /// until it holds a key, and a batch sized for a key would earn a 429 anonymous.
    pub fn batch_size(&self) -> usize {
        if self.api_key.is_some() {
            Self::MAX_JOBS_WITH_KEY
        } else {
            Self::MAX_JOBS_ANONYMOUS
        }
    }

    async fn resolve_chunk(&self, chunk: &[ResolveQuery<'_>]) -> Vec<ResolveOutcome> {
        let body: Vec<serde_json::Value> = chunk
            .iter()
            .map(|q| serde_json::json!({ "idType": "ID_ISIN", "idValue": q.isin }))
            .collect();

        let mut request = self
            .client
            .post(OPENFIGI_MAPPING_URL)
            .timeout(OPENFIGI_TIMEOUT)
            .json(&body);
        if let Some(key) = self.api_key.as_deref() {
            request = request.header("X-OPENFIGI-APIKEY", key);
        }

        let response = match request.send().await {
            Ok(response) => response,
            // A refused connection or a timeout is "we could not ask", which is not the
            // same answer as "the provider has never heard of it" (#92).
            Err(e) => {
                eprintln!("WARN: OpenFIGI request failed: {e}");
                return vec![ResolveOutcome::ProviderDown; chunk.len()];
            }
        };

        let retry_after = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
            .map(Duration::from_secs);
        if let Some(outcomes) = status_outcomes(response.status(), retry_after, chunk.len()) {
            eprintln!(
                "WARN: OpenFIGI answered {} for {} job(s)",
                response.status(),
                chunk.len()
            );
            return outcomes;
        }

        let results: Vec<FigiJob> = match response.json().await {
            Ok(results) => results,
            Err(e) => {
                eprintln!("WARN: OpenFIGI parse error: {e}");
                return vec![ResolveOutcome::ProviderDown; chunk.len()];
            }
        };

        chunk
            .iter()
            .enumerate()
            .map(|(i, q)| match results.get(i) {
                // Fewer answers than questions is the provider failing to answer, not an
                // instrument it has never heard of.
                None => ResolveOutcome::ProviderDown,
                Some(job) => outcome_for(job.data.as_deref().unwrap_or_default(), q.mic),
            })
            .collect()
    }
}

#[async_trait::async_trait]
impl IdentityResolver for OpenFigiResolver {
    fn batch_size(&self) -> usize {
        self.batch_size()
    }

    async fn resolve_many(&self, batch: &[ResolveQuery<'_>]) -> Vec<ResolveOutcome> {
        let mut outcomes = Vec::with_capacity(batch.len());
        for range in batches(batch.len(), self.batch_size()) {
            let chunk = self.resolve_chunk(&batch[range.clone()]).await;
            // A chunk the provider refused (429 or unaskable) tells us what the next one
            // will say. Asking anyway adds requests to a throttle every other caller in
            // this process shares, and the answers would be discarded the same way.
            let stop = chunk.iter().find_map(|outcome| match outcome {
                ResolveOutcome::RateLimited { retry_after } => Some(ResolveOutcome::RateLimited {
                    retry_after: *retry_after,
                }),
                ResolveOutcome::ProviderDown => Some(ResolveOutcome::ProviderDown),
                _ => None,
            });
            outcomes.extend(chunk);
            if let Some(stop) = stop {
                let remaining = batch.len() - range.end;
                outcomes.extend(std::iter::repeat_n(stop, remaining));
                break;
            }
        }
        outcomes
    }

    fn provider(&self) -> &'static str {
        "openfigi"
    }
}

#[derive(serde::Deserialize)]
struct FigiJob {
    /// `null` for an ISIN the provider could not map. The per-job `error` string that comes
    /// with it ("No identifier found.") says the same thing, so it is deliberately not
    /// modelled: both spellings are `UnknownSymbol`.
    data: Option<Vec<FigiRecord>>,
}

#[derive(serde::Deserialize)]
struct FigiRecord {
    ticker: Option<String>,
    name: Option<String>,
    #[serde(rename = "exchCode")]
    exch_code: Option<String>,
    #[serde(rename = "securityType")]
    security_type: Option<String>,
}

/// A whole chunk's outcome from a response that is not 2xx; `None` means "parse the body".
/// Pure, so the 429 rule is tested without a socket: `RateLimited` is its own answer and
/// must never be folded into `UnknownSymbol`.
fn status_outcomes(
    status: reqwest::StatusCode,
    retry_after: Option<Duration>,
    len: usize,
) -> Option<Vec<ResolveOutcome>> {
    if status.is_success() {
        return None;
    }
    let outcome = if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        ResolveOutcome::RateLimited { retry_after }
    } else {
        // Every other non-2xx — 5xx, 401, 403, 400 and 404 alike — is `ProviderDown`.
        // This endpoint answers "no identifier found" with a 200 and `data: null`, which
        // `outcome_for` turns into `UnknownSymbol`; a 404 from `/v3/mapping` therefore means
        // the endpoint moved or the provider faulted, not that the caller's ISIN is wrong.
        // Reporting it as `UnknownSymbol` would blame the user's ticker for the API having
        // moved — §7's inversion, in the other direction.
        ResolveOutcome::ProviderDown
    };
    Some(vec![outcome; len])
}

/// The index ranges one request may carry, in order. Pure, so the arithmetic is tested
/// without a socket: OpenFIGI rejects more than [`OpenFigiResolver::MAX_JOBS_ANONYMOUS`]
/// jobs, and a resolver that posted the whole batch would turn an entire import into
/// `ProviderDown` on the first request.
fn batches(len: usize, size: usize) -> Vec<std::ops::Range<usize>> {
    debug_assert!(size > 0, "a batch size of zero never advances");
    (0..len)
        .step_by(size)
        .map(|start| start..(start + size).min(len))
        .collect()
}

/// What one job's records mean. Every decision lives here so it can be tested without a
/// network: the HTTP call above only moves bytes and statuses.
fn outcome_for(records: &[FigiRecord], mic: Option<&str>) -> ResolveOutcome {
    // A record with no ticker has no provider symbol to write, so it cannot be an answer.
    let named: Vec<&FigiRecord> = records.iter().filter(|r| r.ticker.is_some()).collect();
    if named.is_empty() {
        return ResolveOutcome::UnknownSymbol;
    }

    // A stated venue selects the listing, whether the ISIN left one record or thirty. It is
    // also a check: `exchCode` "US" is shared by NYSE, Nasdaq and NYSE Arca, so a venue
    // that cannot be told apart selects several and the answer is `Ambiguous` — the truth,
    // rather than a guess.
    let selected: Vec<&&FigiRecord> = match mic.and_then(exch_code_for) {
        Some(code) => named
            .iter()
            .filter(|r| r.exch_code.as_deref() == Some(code))
            .collect(),
        // No venue, and one listing in total: nothing was left to choose.
        None if named.len() == 1 => named.iter().collect(),
        None => Vec::new(),
    };

    if selected.len() == 1
        && let Some(provider_symbol) = provider_symbol_for(selected[0])
    {
        return ResolveOutcome::Resolved {
            provider_symbol,
            ticker: selected[0].ticker.clone(),
            name: selected[0].name.clone(),
            security_type: selected[0].security_type.clone(),
        };
    }

    // Everything else is a list to choose from: no venue and several listings, a venue that
    // selected none or could not tell two apart, or a listing whose venue has no suffix.
    ResolveOutcome::Ambiguous(named.iter().map(|r| candidate_for(r)).collect())
}

fn candidate_for(record: &FigiRecord) -> Candidate {
    let ticker = record.ticker.clone().unwrap_or_default();
    let provider_symbol = provider_symbol_for(record).unwrap_or_else(|| ticker.clone());
    let exch_code = record.exch_code.clone().unwrap_or_default();
    let mic = record
        .exch_code
        .as_deref()
        .and_then(mic_for_exch_code)
        .map(|mic| mic.to_string());
    Candidate {
        name: record.name.clone().unwrap_or_else(|| provider_symbol.clone()),
        provider_symbol,
        exch_code,
        mic,
    }
}

/// The listing's symbol in the provider's dialect: its ticker plus the suffix Yahoo spells
/// that exchange with. `None` when the venue is one this table does not know, which is what
/// stops a foreign listing being written under a bare ticker — `historical_prices` was keyed
/// by this string, so a symbol that named no venue was a series nobody could read back.
fn provider_symbol_for(record: &FigiRecord) -> Option<String> {
    let ticker = record.ticker.as_deref()?;
    let suffix = yahoo_suffix_for_exch_code(record.exch_code.as_deref()?)?;
    Some(format!("{ticker}{suffix}"))
}

/// The Yahoo suffix for an OpenFIGI `exchCode`, joined through [`MIC_TO_EXCH_CODE`] — the
/// only bridge between the two vocabularies. The join is not a bijection: "US" belongs to
/// three MICs, and all three spell the same empty suffix, so the first row answers for all.
fn yahoo_suffix_for_exch_code(exch_code: &str) -> Option<&'static str> {
    MIC_TO_EXCH_CODE
        .iter()
        .find(|(_, code)| *code == exch_code)
        .and_then(|(mic, _)| yahoo_suffix_for(mic))
}

/// The Yahoo suffix for a MIC, or `None` for a venue the table does not list.
fn yahoo_suffix_for(mic: &str) -> Option<&'static str> {
    MIC_TO_YAHOO_SUFFIX
        .iter()
        .find(|(m, _)| *m == mic)
        .map(|(_, suffix)| *suffix)
}

/// The provider symbols for a batch of assets, keyed by `asset_id`.
///
/// **Absence means "no resolution", not "no price".** Callers fall back to `assets.symbol`
/// (§5.4), so an empty map is the ordinary state for every asset imported before 1a and for
/// every CSV-imported asset, which has no ISIN to resolve from. This function deliberately
/// does not substitute the label: a reader must be able to tell "resolved" from "fell back",
/// and the gate in `check_no_symbol_pricing.sh` depends on that distinction being visible at
/// the call site.
///
/// One query per call. `build_tax_report` and `compute_performance` both run per portfolio
/// open, so a per-asset read here would be an N+1 on the hottest path in the app.
pub async fn provider_symbols_for(pool: &PgPool, asset_ids: &[i64]) -> HashMap<i64, String> {
    if asset_ids.is_empty() {
        return HashMap::new();
    }
    // `provider_symbol` is written in the price provider's dialect (§5.1), which is what the
    // price path needs. The primary key guarantees **at most** one row per (asset, provider),
    // not one per asset — 1a writes only `openfigi`, so today the distinction is invisible.
    sqlx::query_as::<_, (i64, String)>(
        "SELECT asset_id, provider_symbol FROM asset_pricing_identity
          WHERE asset_id = ANY($1)",
    )
    .bind(asset_ids)
    .fetch_all(pool)
    .await
    .map(|rows| rows.into_iter().collect())
    .unwrap_or_else(|e| {
        // A failed read is a missing cache, not a failed report: the fallback is the label,
        // and refusing here would turn a database hiccup into a pricing outage.
        eprintln!("WARN: could not read pricing identity: {e}");
        HashMap::new()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // `FakeResolver` and `offline_identity_resolver` are `#[cfg(debug_assertions)]`, so the
    // tests that build one are gated the same way and `mod tests` is not: `cargo test
    // --release` must still compile the table and outcome tests.
    #[cfg(debug_assertions)]
    fn query<'a>(isin: &'a str, mic: Option<&'a str>) -> ResolveQuery<'a> {
        ResolveQuery { isin, mic }
    }

    fn record(ticker: &str, exch_code: &str, name: &str) -> FigiRecord {
        FigiRecord {
            ticker: Some(ticker.into()),
            name: Some(name.into()),
            exch_code: Some(exch_code.into()),
            security_type: None,
        }
    }

    /// One ISIN, two listings — the shape that made the old rule guess.
    fn vwce_listings() -> Vec<FigiRecord> {
        vec![
            record("VWCE", "GY", "Vanguard FTSE All-World"),
            record("VWCE", "NA", "Vanguard FTSE All-World"),
        ]
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn a_single_listing_resolves_without_a_venue() {
        let r = FakeResolver::new(vec![(
            vec!["US0378331005"],
            ResolveOutcome::Resolved { provider_symbol: "AAPL".into(), ticker: None, name: None, security_type: None },
        )]);
        let out = r.resolve_many(&[query("US0378331005", None)]).await;
        assert_eq!(out, vec![ResolveOutcome::Resolved { provider_symbol: "AAPL".into(), ticker: None, name: None, security_type: None }]);
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn several_listings_without_a_venue_are_ambiguous_not_a_guess() {
        // The rule this replaces picked `exchCode == "LX"` then the first row.
        let r = FakeResolver::new(vec![(
            vec!["IE00BK5BQT80"],
            ResolveOutcome::Ambiguous(vec![
                Candidate { provider_symbol: "VWCE.DE".into(), exch_code: "GY".into(), mic: Some("XETR".into()), name: "Vanguard FTSE All-World".into() },
                Candidate { provider_symbol: "VWCE.AS".into(), exch_code: "NA".into(), mic: Some("XAMS".into()), name: "Vanguard FTSE All-World".into() },
            ]),
        )]);
        let out = r.resolve_many(&[query("IE00BK5BQT80", None)]).await;
        assert!(matches!(out[0], ResolveOutcome::Ambiguous(ref c) if c.len() == 2));
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn one_outcome_per_query_in_order() {
        let r = FakeResolver::new(vec![
            (vec!["A"], ResolveOutcome::Resolved { provider_symbol: "A.X".into(), ticker: None, name: None, security_type: None }),
            (vec!["B"], ResolveOutcome::UnknownSymbol),
        ]);
        let out = r.resolve_many(&[query("A", None), query("B", None)]).await;
        assert_eq!(out.len(), 2);
        assert!(matches!(out[1], ResolveOutcome::UnknownSymbol));
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn an_unscripted_isin_is_unknown_not_a_guess() {
        // The fallback is a field, not a literal `"*"` ISIN: the answer for an ISIN nobody
        // scripted must not depend on the string.
        let r = FakeResolver::new(vec![(
            vec!["A"],
            ResolveOutcome::Resolved { provider_symbol: "A.X".into(), ticker: None, name: None, security_type: None },
        )]);
        let out = r.resolve_many(&[query("ZZ0000000000", None)]).await;
        assert!(matches!(out[0], ResolveOutcome::UnknownSymbol));
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn the_offline_resolver_never_lets_a_call_fail_a_write() {
        let out = offline_identity_resolver()
            .resolve_many(&[query("US0378331005", Some("XNAS"))])
            .await;
        assert_eq!(out, vec![ResolveOutcome::ProviderDown]);
    }

    #[test]
    fn the_mic_table_has_no_duplicate_mics_and_no_empty_codes() {
        for (mic, code) in MIC_TO_EXCH_CODE {
            assert_eq!(mic.len(), 4, "{mic} is not a four-letter MIC");
            assert!(!code.is_empty());
        }
        let mut seen: Vec<_> = MIC_TO_EXCH_CODE.iter().map(|(m, _)| *m).collect();
        seen.sort_unstable();
        let before = seen.len();
        seen.dedup();
        assert_eq!(seen.len(), before, "a MIC appears twice");
    }

    #[test]
    fn the_venue_maps_to_openfigis_dialect() {
        assert_eq!(exch_code_for("XETR"), Some("GY"));
        assert_eq!(exch_code_for("xetr"), None, "callers normalise first");
        assert_eq!(exch_code_for("ZZZZ"), None);
    }

    #[test]
    fn the_openfigi_code_maps_back_to_at_most_one_mic() {
        assert_eq!(mic_for_exch_code("IM"), Some("XMIL"), "a 1:1 code resolves");
        assert_eq!(mic_for_exch_code("US"), None, "US is three MICs, never a guess");
        assert_eq!(mic_for_exch_code("ZZ"), None, "an unknown code is no venue");
    }

    #[test]
    fn the_two_venue_tables_cover_the_same_mics() {
        // A venue that can select a listing but has no suffix would fall back to a bare
        // ticker, which is the ambiguity this slice exists to remove.
        for (mic, _) in MIC_TO_EXCH_CODE {
            assert!(yahoo_suffix_for(mic).is_some(), "{mic} has no Yahoo suffix row");
        }
        for (mic, _) in MIC_TO_YAHOO_SUFFIX {
            assert!(validate_mic(mic), "{mic} is not in MIC_TO_EXCH_CODE");
        }
    }

    #[test]
    fn the_venue_spells_yahoos_dialect() {
        assert_eq!(yahoo_suffix_for("XETR"), Some(".DE"));
        assert_eq!(yahoo_suffix_for("XNAS"), Some(""), "US listings carry no suffix");
        assert_eq!(yahoo_suffix_for("ZZZZ"), None);
        assert_eq!(yahoo_suffix_for_exch_code("GY"), Some(".DE"), "joined through the MIC");
        assert_eq!(yahoo_suffix_for_exch_code("US"), Some(""));
        assert_eq!(yahoo_suffix_for_exch_code("ZZ"), None);
    }

    #[test]
    fn a_venue_selects_one_of_several_listings() {
        let records = vwce_listings();
        assert_eq!(
            outcome_for(&records, Some("XETR")),
            ResolveOutcome::Resolved {
                provider_symbol: "VWCE.DE".into(),
                ticker: Some("VWCE".into()),
                name: Some("Vanguard FTSE All-World".into()),
                security_type: None,
            },
        );
    }

    #[test]
    fn no_venue_and_several_listings_is_ambiguous() {
        assert!(matches!(
            outcome_for(&vwce_listings(), None),
            ResolveOutcome::Ambiguous(_)
        ));
    }

    #[test]
    fn a_venue_matching_nothing_is_ambiguous_not_a_first_row() {
        assert!(matches!(
            outcome_for(&vwce_listings(), Some("XLON")),
            ResolveOutcome::Ambiguous(_)
        ));
    }

    #[test]
    fn one_listing_and_no_venue_resolves_from_its_own_exchange() {
        // Nothing was left to choose, so the record's own venue is the venue to spell.
        let records = vec![record("VWCE", "GY", "Vanguard FTSE All-World")];
        assert_eq!(
            outcome_for(&records, None),
            ResolveOutcome::Resolved {
                provider_symbol: "VWCE.DE".into(),
                ticker: Some("VWCE".into()),
                name: Some("Vanguard FTSE All-World".into()),
                security_type: None,
            },
        );
    }

    #[test]
    fn the_records_own_security_type_is_carried_to_the_caller() {
        // `GET /api/assets/lookup` answers with an `asset_type`; the resolver parses the
        // provider's spelling here so that mapping has something to map. A `Resolved` that
        // dropped it would leave every lookup answering `STOCK`.
        let mut listing = record("VWCE", "GY", "Vanguard FTSE All-World");
        listing.security_type = Some("ETF".into());
        assert_eq!(
            outcome_for(&[listing], None),
            ResolveOutcome::Resolved {
                provider_symbol: "VWCE.DE".into(),
                ticker: Some("VWCE".into()),
                name: Some("Vanguard FTSE All-World".into()),
                security_type: Some("ETF".into()),
            },
        );
    }

    #[test]
    fn a_venue_that_names_a_different_listing_is_not_resolved_to_it() {
        // One record, but on Amsterdam, while the caller said Xetra. Resolving to `.DE`
        // would be a symbol for a listing the ISIN does not have there — the "different
        // listing" failure the MIC table's comment already names.
        let records = vec![record("VWCE", "NA", "Vanguard FTSE All-World")];
        assert!(matches!(
            outcome_for(&records, Some("XETR")),
            ResolveOutcome::Ambiguous(_)
        ));
    }

    #[test]
    fn a_venue_this_table_cannot_spell_is_ambiguous_not_a_bare_ticker() {
        // A listing on an exchange outside the table (`ZZ`) has no suffix, so the symbol
        // cannot be written: the candidate list is the honest answer.
        let records = vec![record("2330", "ZZ", "TSMC")];
        let outcome = outcome_for(&records, None);
        assert_eq!(
            outcome,
            ResolveOutcome::Ambiguous(vec![Candidate {
                provider_symbol: "2330".into(),
                exch_code: "ZZ".into(),
                mic: None,
                name: "TSMC".into(),
            }])
        );
    }

    #[test]
    fn a_record_with_no_ticker_is_not_an_answer() {
        let records = vec![FigiRecord { ticker: None, name: Some("Nameless".into()), exch_code: Some("GY".into()), security_type: None }];
        assert_eq!(outcome_for(&records, Some("XETR")), ResolveOutcome::UnknownSymbol);
    }

    #[test]
    fn a_429_is_rate_limited_and_keeps_the_providers_backoff() {
        let outcomes = status_outcomes(
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            Some(Duration::from_secs(30)),
            2,
        );
        assert_eq!(
            outcomes,
            Some(vec![
                ResolveOutcome::RateLimited { retry_after: Some(Duration::from_secs(30)) };
                2
            ])
        );
        assert_eq!(
            status_outcomes(reqwest::StatusCode::TOO_MANY_REQUESTS, None, 1),
            Some(vec![ResolveOutcome::RateLimited { retry_after: None }])
        );
    }

    #[test]
    fn an_answer_that_is_not_a_2xx_is_provider_down_never_unknown_symbol() {
        for status in [
            reqwest::StatusCode::INTERNAL_SERVER_ERROR,
            reqwest::StatusCode::UNAUTHORIZED,
            reqwest::StatusCode::BAD_REQUEST,
            // A 404 is here on purpose: OpenFIGI answers "no such identifier" with a 200
            // and `data: null`, so a 404 from this endpoint is a fault, not an answer
            // about the ISIN. Reporting it as `UnknownSymbol` would blame the caller.
            reqwest::StatusCode::NOT_FOUND,
        ] {
            assert_eq!(
                status_outcomes(status, None, 1),
                Some(vec![ResolveOutcome::ProviderDown]),
                "{status} is not an unknown symbol",
            );
        }
        assert_eq!(status_outcomes(reqwest::StatusCode::OK, None, 3), None);
    }

    #[test]
    fn the_batch_size_is_ten_anonymous_and_a_hundred_with_a_key() {
        assert_eq!(OpenFigiResolver::new(None).batch_size(), 10);
        assert_eq!(
            OpenFigiResolver::new(Some("key".into())).batch_size(),
            100
        );
    }

    #[test]
    fn a_batch_is_split_into_the_chunks_one_request_may_carry() {
        assert!(batches(0, 10).is_empty(), "nothing to send is no request");

        assert_eq!(batches(10, 10), vec![0..10], "a full batch is one request");
        assert_eq!(
            batches(11, 10),
            vec![0..10, 10..11],
            "the eleventh job needs a second request, not the same oversized one"
        );
        assert_eq!(batches(13, 10), vec![0..10, 10..13]);
        assert_eq!(batches(101, 100), vec![0..100, 100..101], "the keyed size");

        let chunks = batches(300, 10);
        assert_eq!(chunks.len(), 30, "300 ISINs anonymous is 30 requests, not one");
        assert!(chunks.iter().all(|range| range.len() == 10), "no chunk exceeds the limit");
        assert_eq!(chunks.first(), Some(&(0..10)));
        assert_eq!(chunks.last(), Some(&(290..300)));

        // The last chunk carries whatever is left over, and nothing is dropped.
        let tail = batches(303, 10);
        assert_eq!(tail.len(), 31);
        assert_eq!(tail.last(), Some(&(300..303)));
        let covered: usize = tail.iter().map(|range| range.len()).sum();
        assert_eq!(covered, 303, "every query lands in exactly one chunk");
    }
}
