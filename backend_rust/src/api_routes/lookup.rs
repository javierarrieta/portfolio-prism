use rocket::{State, serde::json::Json, http::Status};
use std::sync::Arc;
use crate::auth::guard::AuthedUser;
use crate::services::identity::{IdentityResolver, ResolveOutcome, ResolveQuery};
use serde::Serialize;
use utoipa::ToSchema;

#[derive(Serialize, ToSchema)]
pub struct AssetLookupResult {
    pub symbol: String,
    pub name: String,
    pub asset_type: String,
}

#[utoipa::path(
    get,
    path = "/api/assets/lookup",
    params(
        ("isin" = String, Query, description = "ISIN to look up (12 alphanumeric characters)")
    ),
    responses(
        (status = 200, description = "Asset metadata resolved from ISIN", body = AssetLookupResult),
        (status = 400, description = "Invalid ISIN format"),
        (status = 404, description = "ISIN not found")
    )
)]
#[get("/assets/lookup?<isin>")]
pub async fn lookup_isin(
    // Authenticated but with no id to check: this route touches none of
    // portfolios/assets/transactions, so there is nothing for the chokepoint to
    // grade. Rate limiting it is a separate issue, not this change.
    _user: AuthedUser,
    isin: String,
    resolver: &State<Arc<dyn IdentityResolver>>,
) -> Result<Json<AssetLookupResult>, Status> {
    if !is_valid_isin(&isin) {
        return Err(Status::BadRequest);
    }

    match resolve_isin(&isin.to_uppercase(), resolver.inner().as_ref()).await {
        Some(result) => Ok(Json(result)),
        None => Err(Status::NotFound),
    }
}

/// The two-provider fallback chain, in one place.
///
/// The route and the agent's `lookup_asset` tool both need exactly this order — OpenFIGI
/// first, Yahoo as the fallback — and two copies would be two places where the order can
/// disagree. A tool that quietly preferred a different provider would answer an agent
/// differently from the UI, which is the kind of difference nobody notices until a
/// normalized symbol fails to match an existing asset.
///
/// As of 1a it also means one client per provider: this module used to run its own OpenFIGI
/// POST (one job per request, any non-2xx → `None`, and an `exchCode == "LX"` pick among
/// several listings). That client is gone. The resolver owns the batching, the 429 rule and
/// the no-guess rule, so a route answer and an import answer cannot be produced by two
/// differently-drifting parsers. Yahoo is still called directly: the resolver is OpenFIGI
/// only, and dropping the second provider is a behaviour change this slice does not make.
pub async fn resolve_isin(
    isin_upper: &str,
    resolver: &dyn IdentityResolver,
) -> Option<AssetLookupResult> {
    let outcome = resolver
        .resolve_many(&[ResolveQuery {
            isin: isin_upper,
            mic: None,
        }])
        .await
        .into_iter()
        .next();

    if let Some(result) = result_from_outcome(isin_upper, outcome) {
        return Some(result);
    }

    // Every non-`Resolved` outcome — `Ambiguous`, `NoUniversalId`, `UnknownSymbol`,
    // `ProviderDown`, `RateLimited` — falls through to Yahoo, which is what this function
    // did when OpenFIGI was called from here. The resolver is OpenFIGI only, so there is
    // nothing to hand a 429's `Retry-After` to.
    if let Some(result) = yahoo_lookup(isin_upper).await {
        return Some(result);
    }

    eprintln!(
        "WARN: ISIN lookup failed for {} (both OpenFIGI and Yahoo)",
        isin_upper
    );
    None
}

/// One resolver outcome in the route's shape, or `None` where the route has no shape for it.
///
/// Pure, and separate from the chain above for the reason `status_outcomes` is pure in the
/// resolver: the outcome mapping is where O8 is decided, and a test that had to go through
/// `resolve_isin` to reach it would also reach Yahoo — a unit test must not touch a live
/// provider to find out what a 404 means.
fn result_from_outcome(
    isin_upper: &str,
    outcome: Option<ResolveOutcome>,
) -> Option<AssetLookupResult> {
    match outcome? {
        ResolveOutcome::Resolved {
            provider_symbol,
            ticker,
            name,
            security_type,
        } => Some(AssetLookupResult {
            // The label, not the provider spelling. `symbol` is what pre-fills the
            // create-asset form and becomes `assets.symbol`, which D1 calls the human
            // label; the venue-suffixed spelling belongs to
            // `asset_pricing_identity.provider_symbol`, which the write path derives from
            // the same outcome. Answering `VWCE.DE` here would store a provider spelling as
            // a user's label, and the old route answered `VWCE`.
            symbol: ticker.unwrap_or(provider_symbol),
            // The resolver carries the provider's name, so the route keeps answering with
            // it. The ISIN is the fallback only for a record the provider left nameless —
            // never the normal answer, which would print `IE00BK5BQT80` in place of
            // "Vanguard FTSE All-World".
            name: name.unwrap_or_else(|| isin_upper.to_string()),
            asset_type: asset_type_from_security_type(security_type.as_deref()).to_string(),
        }),
        // O8 is open: `Ambiguous` and `NoUniversalId` have no field in `AssetLookupResult`
        // to carry a list of listings or a reason, so they keep today's 404 (`None` here,
        // Yahoo below, then `NotFound`). The question O8 leaves open is what the *body*
        // says for a choice; it is not which client asks, and that client is now shared.
        _ => None,
    }
}

/// OpenFIGI's raw `securityType` as this app's `asset_type` vocabulary
/// (`backup::KNOWN_ASSET_TYPES`). The provider's spelling is data; what it means for a
/// portfolio is this route's decision, which is why the mapping lives here and not in the
/// resolver. An unrecognised or absent type is `STOCK`, which is what the route answered
/// for those records before it delegated.
fn asset_type_from_security_type(security_type: Option<&str>) -> &'static str {
    match security_type.unwrap_or("") {
        "Open-End Fund" | "Mutual Fund" => "MUTUAL_FUND",
        "ETF" | "Exchange Traded Fund" => "ETF",
        "Common Stock" | "Equity" | "Preferred Stock" => "STOCK",
        "Crypto" | "Cryptocurrency" => "CRYPTO",
        "Index" => "ETF",
        _ => "STOCK",
    }
}

async fn yahoo_lookup(isin: &str) -> Option<AssetLookupResult> {
    let client = reqwest::Client::new();
    let url = format!(
        "https://query1.finance.yahoo.com/v1/finance/search?q={}",
        isin
    );

    let response = client
        .get(&url)
        .header("User-Agent", "Mozilla/5.0")
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|e| {
            eprintln!("WARN: Yahoo lookup network error for {}: {}", isin, e);
            e
        })
        .ok()?;

    let status = response.status();
    if !status.is_success() {
        eprintln!("WARN: Yahoo lookup returned {} for {}", status, isin);
        return None;
    }

    let body: serde_json::Value = response.json().await.map_err(|e| {
        eprintln!("WARN: Yahoo lookup parse error for {}: {}", isin, e);
        e
    })
    .ok()?;

    let quote = body
        .get("quotes")
        .and_then(|q| q.as_array())
        .and_then(|arr| arr.first())?;

    let symbol = quote.get("symbol")?.as_str()?;
    let name = quote.get("name").and_then(|n| n.as_str()).unwrap_or(symbol);
    let exchange = quote.get("exchange").and_then(|e| e.as_str()).unwrap_or("");

    let asset_type = if exchange.contains("CB") || exchange.contains("CM") {
        "CRYPTO"
    } else if exchange.contains("INDEX") {
        "ETF"
    } else {
        "STOCK"
    };

    Some(AssetLookupResult {
        symbol: symbol.to_string(),
        name: name.to_string(),
        asset_type: asset_type.to_string(),
    })
}

/// Shape **and** the ISO 6166 check digit.
///
/// The digit is not decoration. An ISIN whose check digit is wrong cannot resolve at any
/// provider — OpenFIGI and Yahoo both answer "no such instrument" — so accepting one moves
/// the failure from a free local rejection to a paid network round trip that ends in a
/// vaguer error. Worse, `services::assets::insert` uses the ISIN as a cross-portfolio
/// uniqueness key, so garbage ISINs are garbage that participates in a uniqueness
/// constraint and can collide with each other.
///
/// The algorithm: expand letters to two digits each (`A`=10 … `Z`=35), then Luhn over the
/// expanded string, with the twelfth character as the check digit.
///
/// This is a tightening. Input that is twelve shape-valid characters but a wrong digit was
/// accepted before and is a 400 now. Real ISINs are unaffected — the vectors in the tests
/// below are live instruments, and the algorithm reproduces each of their digits from the
/// first eleven characters.
pub fn is_valid_isin(isin: &str) -> bool {
    let isin = isin.to_uppercase();
    if isin.len() != 12 {
        return false;
    }
    let mut chars = isin.chars();
    let country_code = chars.next().unwrap();
    let second = chars.next().unwrap();
    if !country_code.is_ascii_alphabetic() || !second.is_ascii_alphabetic() {
        return false;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric()) {
        return false;
    }

    let (body, check) = isin.split_at(11);
    let expected: u8 = match check.parse::<u8>() {
        Ok(d) => d,
        Err(_) => return false,
    };
    isin_check_digit(body) == Some(expected)
}

/// The ISO 6166 check digit for the first eleven characters, or `None` if they are not a
/// valid body.
fn isin_check_digit(body: &str) -> Option<u8> {
    // Letters become two decimal digits each, so the expanded form is longer than the input.
    let mut digits: Vec<u8> = Vec::with_capacity(body.len() + 4);
    for ch in body.chars() {
        if ch.is_ascii_digit() {
            digits.push(ch as u8 - b'0');
        } else if ch.is_ascii_alphabetic() {
            let value = (ch as u8 - b'A') + 10;
            digits.push(value / 10);
            digits.push(value % 10);
        } else {
            return None;
        }
    }

    // Luhn, read from the right of the body: the digit immediately left of the check digit
    // is doubled, then every second one after that.
    let mut sum: u32 = 0;
    for (i, d) in digits.iter().rev().enumerate() {
        let mut d = u32::from(*d);
        if i % 2 == 0 {
            d *= 2;
            if d > 9 {
                d -= 9;
            }
        }
        sum += d;
    }
    Some(((10 - (sum % 10)) % 10) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    // `FakeResolver` is `#[cfg(debug_assertions)]` — a test double must not be reachable
    // from a release build — so the tests that build one are gated the same way, and this
    // module still compiles under `cargo test --release`. `services::identity`'s own test
    // module states the invariant; this one keeps it.
    #[cfg(debug_assertions)]
    use crate::services::identity::FakeResolver;
    #[cfg(debug_assertions)]
    use crate::services::identity::Candidate;

    /// What the resolver answers for one ISIN, without the Yahoo fallback that a full
    /// `resolve_isin` call would invoke. The tests below use this wherever the outcome is
    /// not `Resolved`, because the fallback is a live HTTP call to `query1.finance.yahoo.com`
    /// and a unit test must not reach a provider to learn what a 404 means.
    #[cfg(debug_assertions)]
    async fn resolver_outcome(r: &FakeResolver, isin: &'static str) -> Option<ResolveOutcome> {
        r.resolve_many(&[ResolveQuery { isin, mic: None }])
            .await
            .into_iter()
            .next()
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn the_route_and_the_resolver_agree_on_an_ambiguous_isin() {
        // O8 is unanswered, so the route keeps today's 404 — but it must reach that answer
        // through the resolver, not through its own client with its own pick rule.
        let r = FakeResolver::new(vec![(
            vec!["IE00BK5BQT80"],
            ResolveOutcome::Ambiguous(vec![Candidate { provider_symbol: "VWCE.DE".into(), exch_code: "GY".into(), name: "Vanguard".into() }]),
        )]);
        let outcome = resolver_outcome(&r, "IE00BK5BQT80").await;
        assert!(result_from_outcome("IE00BK5BQT80", outcome).is_none());
    }

    #[test]
    fn every_outcome_that_is_not_one_listing_is_not_a_route_result() {
        // §7's taxonomy, whole: the two the route has no shape for (`Ambiguous`,
        // `NoUniversalId`) and the three that mean nothing was resolved. All five keep the
        // 404 that O8 leaves in place, and all five still fall through to Yahoo.
        for outcome in [
            ResolveOutcome::Ambiguous(Vec::new()),
            ResolveOutcome::NoUniversalId,
            ResolveOutcome::UnknownSymbol,
            ResolveOutcome::ProviderDown,
            ResolveOutcome::RateLimited { retry_after: None },
        ] {
            assert!(
                result_from_outcome("IE00BK5BQT80", Some(outcome.clone())).is_none(),
                "{outcome:?} is not a route result"
            );
        }
        assert!(result_from_outcome("IE00BK5BQT80", None).is_none(), "an empty batch is no answer either");
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn a_resolved_isin_keeps_the_route_shape() {
        let r = FakeResolver::new(vec![(
            vec!["US0378331005"],
            ResolveOutcome::Resolved {
                provider_symbol: "AAPL".into(),
                ticker: Some("AAPL".into()),
                name: Some("Apple Inc".into()),
                security_type: Some("Common Stock".into()),
            },
        )]);
        let out = resolve_isin("US0378331005", &r).await.expect("resolved");
        assert_eq!(out.symbol, "AAPL");
        assert_eq!(out.name, "Apple Inc", "the provider's name, not the ISIN");
        assert_eq!(out.asset_type, "STOCK");
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn a_venue_suffixed_listing_answers_its_bare_ticker() {
        // D1: `symbol` is the human label the create-asset form pre-fills, and it becomes
        // `assets.symbol`. For a Xetra listing OpenFIGI's ticker is `VWCE` and the venue
        // dialect is `VWCE.DE`; pre-filling the suffixed spelling would store a provider
        // spelling as a user's label. The old route answered the ticker.
        let r = FakeResolver::new(vec![(
            vec!["IE00BK5BQT80"],
            ResolveOutcome::Resolved {
                provider_symbol: "VWCE.DE".into(),
                ticker: Some("VWCE".into()),
                name: Some("Vanguard FTSE All-World".into()),
                security_type: Some("ETF".into()),
            },
        )]);
        let out = resolve_isin("IE00BK5BQT80", &r).await.expect("resolved");
        assert_eq!(out.symbol, "VWCE", "the label, not the provider's spelling");

        // The other half of D1, from the same scripted outcome: the write path stores the
        // suffixed spelling in `asset_pricing_identity.provider_symbol`, and it reads the
        // field this outcome carries. `tests/write_seam_test.rs`
        // (`the_label_prefilled_and_the_provider_symbol_stored_are_the_two_d1_values`)
        // pins the stored row over a real POST.
        let outcome = resolver_outcome(&r, "IE00BK5BQT80").await.expect("one outcome");
        let ResolveOutcome::Resolved { provider_symbol, .. } = outcome else {
            panic!("scripted to resolve");
        };
        assert_eq!(provider_symbol, "VWCE.DE", "the write path's value, unchanged");
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn a_listing_with_no_ticker_falls_back_to_the_provider_symbol() {
        // `Resolved` only exists for a record with a ticker, so this is defensive: the label
        // must never be empty, and the provider spelling is the best available answer.
        let r = FakeResolver::new(vec![(
            vec!["US0378331005"],
            ResolveOutcome::Resolved {
                provider_symbol: "VWCE.DE".into(),
                ticker: None,
                name: None,
                security_type: None,
            },
        )]);
        let out = resolve_isin("US0378331005", &r).await.expect("resolved");
        assert_eq!(out.symbol, "VWCE.DE");
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn a_fund_keeps_its_asset_type_through_the_resolver() {
        // The mapping moved out of the deleted client without changing: a resolved ETF or
        // fund must not arrive as `STOCK`, because this is what pre-fills the create-asset
        // form.
        let r = FakeResolver::new(vec![(
            vec!["IE00BK5BQT80"],
            ResolveOutcome::Resolved {
                provider_symbol: "VWCE.DE".into(),
                ticker: Some("VWCE".into()),
                name: Some("Vanguard FTSE All-World".into()),
                security_type: Some("ETF".into()),
            },
        )]);
        let out = resolve_isin("IE00BK5BQT80", &r).await.expect("resolved");
        assert_eq!(out.asset_type, "ETF");
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn a_record_with_no_name_is_named_by_its_isin() {
        let r = FakeResolver::new(vec![(
            vec!["US0378331005"],
            ResolveOutcome::Resolved {
                provider_symbol: "AAPL".into(),
                ticker: Some("AAPL".into()),
                name: None,
                security_type: None,
            },
        )]);
        let out = resolve_isin("US0378331005", &r).await.expect("resolved");
        assert_eq!(out.name, "US0378331005");
        assert_eq!(out.asset_type, "STOCK", "no type is the default the route always used");
    }

    /// Every arm of the mapping, pinned: these are the four `asset_type` values the app
    /// knows (`backup::KNOWN_ASSET_TYPES`), reached from the provider's spellings.
    #[test]
    fn the_security_type_vocabulary_maps_to_the_apps_asset_types() {
        for (security_type, asset_type) in [
            ("Open-End Fund", "MUTUAL_FUND"),
            ("Mutual Fund", "MUTUAL_FUND"),
            ("ETF", "ETF"),
            ("Exchange Traded Fund", "ETF"),
            ("Index", "ETF"),
            ("Common Stock", "STOCK"),
            ("Equity", "STOCK"),
            ("Preferred Stock", "STOCK"),
            ("Crypto", "CRYPTO"),
            ("Cryptocurrency", "CRYPTO"),
            ("", "STOCK"),
            ("Something New", "STOCK"),
        ] {
            assert_eq!(
                asset_type_from_security_type(Some(security_type)),
                asset_type,
                "{security_type:?}"
            );
        }
        assert_eq!(asset_type_from_security_type(None), "STOCK");
    }

    /// Live instruments, each verified against its own check digit. These are the proof that
    /// the tightening does not reject real ISINs: every one of these digits is reproduced
    /// from the first eleven characters, including the two whose bodies carry letters.
    #[test]
    fn accepts_real_instruments() {
        for isin in [
            "US0378331005", // Apple
            "US5949181045", // Microsoft
            "US88160R1014", // Tesla — body contains a letter
            "DE000BAY0017", // Bayer AG — body contains letters
            "DE0007164600", // Deutsche Telekom
            "FR0000131906", // Renault
            "GB0002634946", // Shell
            "IE00B3RBWM25", // Vanguard FTSE All-World — body contains letters
            "CH0038863350", // Novartis
            "JP3756600007", // Sony Group
        ] {
            assert!(is_valid_isin(isin), "{isin} is a real ISIN and must be accepted");
        }
    }

    #[test]
    fn rejects_a_wrong_check_digit() {
        // The shape is perfect; only the digit is wrong. This is the whole point: before the
        // digit was computed, every one of these passed.
        for bad in [
            "US0378331004", // Apple, digit decremented
            "US0378331006", // Apple, digit incremented
            "IE00B3RBWM24", // Vanguard, digit decremented
            "BTC123456789", // shape-valid, never issued
        ] {
            assert!(!is_valid_isin(bad), "{bad} must be rejected on its check digit");
        }
    }

    #[test]
    fn test_valid_isin() {
        assert!(is_valid_isin("US0378331005"));
        assert!(is_valid_isin("DE000BAY0017"));
    }

    #[test]
    fn test_invalid_isin_too_short() {
        assert!(!is_valid_isin("US037833100"));
    }

    #[test]
    fn test_invalid_isin_too_long() {
        assert!(!is_valid_isin("US03783310050"));
    }

    #[test]
    fn test_invalid_isin_non_alphanumeric() {
        assert!(!is_valid_isin("US037833100!"));
    }

    #[test]
    fn test_invalid_isin_no_country_code() {
        assert!(!is_valid_isin("0378331005"));
    }

    #[test]
    fn test_invalid_isin_lowercase_country_code() {
        assert!(is_valid_isin("us0378331005"));
    }
}
