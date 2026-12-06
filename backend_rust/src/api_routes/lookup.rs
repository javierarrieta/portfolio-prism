use rocket::{State, serde::json::Json, http::Status};
use std::sync::Arc;
use crate::auth::guard::AuthedUser;
use crate::services::identity::{Candidate, IdentityResolver, ResolveOutcome, ResolveQuery};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// One listing an ISIN maps to, in the provider's own spelling.
///
/// This is what the resolver found, carried to the caller rather than reduced to one row.
/// `provider_symbol` is the venue-dialect ticker (`VWCE.DE`) and `exch_code` the provider's
/// exchange code, so a caller that shows the list shows two listings apart even when their
/// names are identical — which for a fund quoted in six venues they are.
///
/// `mic` is the field a caller acts on. `exch_code` is OpenFIGI's own spelling and
/// `AssetCreate.exchange` refuses it with a 400 (`normalise_mic` wants an ISO 10383 MIC), so
/// without `mic` this route would hand out a listing the caller cannot create. The two
/// candidate surfaces — here and `POST /api/assets/resolve-identity` — carry the same three
/// venue fields for that reason; a picker pointed at either can send the same payload.
#[derive(Serialize, Deserialize, ToSchema, Debug, Clone, PartialEq, Eq)]
pub struct LookupCandidate {
    pub provider_symbol: String,
    pub exch_code: String,
    /// The ISO 10383 MIC for `exch_code`, or `null` when the provider's code names zero or
    /// more than one venue. The create path sends `mic`, never `exch_code`.
    pub mic: Option<String>,
    pub name: String,
}

#[derive(Serialize, Deserialize, ToSchema, Debug, Clone, PartialEq, Eq)]
pub struct AssetLookupResult {
    /// Null when the ISIN maps to more than one listing: the caller picks from `candidates`.
    pub symbol: Option<String>,
    pub name: Option<String>,
    pub asset_type: Option<String>,
    /// Empty when there is exactly one listing.
    pub candidates: Vec<LookupCandidate>,
}

/// What a lookup answers, before it is a status code.
///
/// It used to be `Option<AssetLookupResult>`, and that type could not say the one thing this
/// route most needs to say: an ISIN with 179 listings was indistinguishable from an ISIN the
/// providers had never heard of, so the route fell through to Yahoo's first search result and
/// answered as though it had resolved something. `Ambiguous` is an answer; `NotFound` is not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IsinLookup {
    /// Exactly one listing. `candidates` is empty.
    Resolved(AssetLookupResult),
    /// Several listings, and which one is right is the caller's decision. Nothing is picked
    /// here — that is the whole point of the variant.
    Ambiguous(Vec<LookupCandidate>),
    /// Neither provider knows the ISIN.
    NotFound,
}

impl IsinLookup {
    /// The `200` body, or `None` where the answer is a `404`.
    ///
    /// One function for both surfaces — `GET /api/assets/lookup` and the agent's
    /// `lookup_asset` tool — because the *body* is what a caller reads and two copies of it
    /// are two places the two surfaces can drift apart. The route sends this as JSON; the
    /// tool sends `json!(this)`.
    pub fn into_body(self) -> Option<AssetLookupResult> {
        match self {
            IsinLookup::Resolved(result) => Some(result),
            // The three nulls are the message: there is no answer to a question that has not
            // been decided yet, and a caller that pre-filled a symbol here would be showing
            // an instrument nobody chose.
            IsinLookup::Ambiguous(candidates) => Some(AssetLookupResult {
                symbol: None,
                name: None,
                asset_type: None,
                candidates,
            }),
            IsinLookup::NotFound => None,
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/assets/lookup",
    params(
        ("isin" = String, Query, description = "ISIN to look up (12 alphanumeric characters)")
    ),
    responses(
        (status = 200, description = "Asset metadata resolved from the ISIN. When the ISIN maps to several listings, `symbol`, `name` and `asset_type` are null and `candidates` lists them for the caller to choose from", body = AssetLookupResult),
        (status = 400, description = "Invalid ISIN format"),
        (status = 404, description = "ISIN not found at either provider")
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

    // `Ambiguous` is a `200`: the request was answered, and the answer is the list. Only
    // `NotFound` is a `404`, which is what `into_body` reports by answering `None`.
    match resolve_isin(&isin.to_uppercase(), resolver.inner().as_ref())
        .await
        .into_body()
    {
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
pub async fn resolve_isin(isin_upper: &str, resolver: &dyn IdentityResolver) -> IsinLookup {
    let outcome = resolver
        .resolve_many(&[ResolveQuery {
            isin: isin_upper,
            mic: None,
        }])
        .await
        .into_iter()
        .next();

    if let Some(answer) = answer_from_outcome(isin_upper, outcome) {
        return answer;
    }

    // Nothing the resolver could report: `NoUniversalId`, `UnknownSymbol`, `ProviderDown`,
    // `RateLimited`, or an empty batch. Every one of those falls through to Yahoo, which is
    // what this function did when OpenFIGI was called from here. The resolver is OpenFIGI
    // only, so there is nothing to hand a 429's `Retry-After` to.
    //
    // `Ambiguous` is deliberately **not** in that list. Yahoo's answer to "which of these 179
    // listings did you mean" is its first search result, which is a guess this route cannot
    // label as one. Several listings are reported as several instead.
    if let Some(result) = yahoo_lookup(isin_upper).await {
        return IsinLookup::Resolved(result);
    }

    eprintln!(
        "WARN: ISIN lookup failed for {} (both OpenFIGI and Yahoo)",
        isin_upper
    );
    IsinLookup::NotFound
}

/// One resolver outcome in the route's shape, or `None` where the resolver has nothing to
/// report and the second provider should be asked.
///
/// Pure, and separate from the chain above for the reason `status_outcomes` is pure in the
/// resolver: the outcome mapping is where O8 is decided, and a test that had to go through
/// `resolve_isin` to reach it would also reach Yahoo — a unit test must not touch a live
/// provider to find out what a 404 means.
fn answer_from_outcome(isin_upper: &str, outcome: Option<ResolveOutcome>) -> Option<IsinLookup> {
    match outcome? {
        ResolveOutcome::Resolved {
            provider_symbol,
            ticker,
            name,
            security_type,
        } => Some(IsinLookup::Resolved(AssetLookupResult {
            // The label, not the provider spelling. `symbol` is what pre-fills the
            // create-asset form and becomes `assets.symbol`, which D1 calls the human
            // label; the venue-suffixed spelling belongs to
            // `asset_pricing_identity.provider_symbol`, which the write path derives from
            // the same outcome. Answering `VWCE.DE` here would store a provider spelling as
            // a user's label, and the old route answered `VWCE`.
            symbol: Some(ticker.unwrap_or(provider_symbol)),
            // The resolver carries the provider's name, so the route keeps answering with
            // it. The ISIN is the fallback only for a record the provider left nameless —
            // never the normal answer, which would print `IE00BK5BQT80` in place of
            // "Vanguard FTSE All-World".
            name: Some(name.unwrap_or_else(|| isin_upper.to_string())),
            asset_type: Some(
                asset_type_from_security_type(security_type.as_deref()).to_string()
            ),
            candidates: Vec::new(),
        })),
        // Several listings: report them, pick nothing. The caller chooses, and until it has
        // chosen there is no symbol to answer with.
        ResolveOutcome::Ambiguous(candidates) => Some(IsinLookup::Ambiguous(
            candidates.into_iter().map(candidate_out).collect(),
        )),
        // No record for the ISIN, a record with no ISIN, a provider that could not answer,
        // and a 429 all mean "nothing to report from this provider". The Yahoo fallback is
        // the next provider to ask (§2), unchanged.
        ResolveOutcome::NoUniversalId
        | ResolveOutcome::UnknownSymbol
        | ResolveOutcome::ProviderDown
        | ResolveOutcome::RateLimited { .. } => None,
    }
}

/// The resolver's candidate in the route's shape, field for field.
fn candidate_out(candidate: Candidate) -> LookupCandidate {
    LookupCandidate {
        provider_symbol: candidate.provider_symbol,
        exch_code: candidate.exch_code,
        mic: candidate.mic,
        name: candidate.name,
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
        symbol: Some(symbol.to_string()),
        name: Some(name.to_string()),
        asset_type: Some(asset_type.to_string()),
        // Yahoo handed back one quote for the ISIN. Whether that quote is the listing the
        // user wanted is not something this answer can claim, which is why it only exists on
        // the path where OpenFIGI had nothing to say at all.
        candidates: Vec::new(),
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
    /// `resolve_isin` call would invoke. The tests that assert on the resolver's fields rather
    /// than on the route's answer use this, because the fallback is a live HTTP call to
    /// `query1.finance.yahoo.com`, and a unit test must not reach a provider to learn what a
    /// 404 means. `answer_from_outcome` is the other seam: it takes this and produces the
    /// route's shape with no network at all, which is where the outcome mapping is tested.
    #[cfg(debug_assertions)]
    async fn resolver_outcome(r: &FakeResolver, isin: &'static str) -> Option<ResolveOutcome> {
        r.resolve_many(&[ResolveQuery { isin, mic: None }])
            .await
            .into_iter()
            .next()
    }

    #[cfg(debug_assertions)]
    fn ambiguous_vwce() -> FakeResolver {
        FakeResolver::new(vec![(
            vec!["IE00BK5BQT80"],
            ResolveOutcome::Ambiguous(vec![
                Candidate {
                    provider_symbol: "VWCE.DE".into(),
                    exch_code: "GY".into(),
                    mic: Some("XETR".into()),
                    name: "Vanguard FTSE All-World".into(),
                },
                Candidate {
                    provider_symbol: "VWCE.F".into(),
                    exch_code: "GF".into(),
                    mic: Some("XFRA".into()),
                    name: "Vanguard FTSE All-World".into(),
                },
            ]),
        )])
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn an_ambiguous_isin_answers_its_candidates_instead_of_a_guessed_symbol() {
        // O8. Before this, every non-`Resolved` outcome fell through to Yahoo, so an ISIN
        // with several listings answered with Yahoo's first search result — a guess, and one
        // the caller could not see was a guess. A fall-through here would answer `Resolved`
        // (after a live HTTP call), which is what this asserts against.
        let answer = resolve_isin("IE00BK5BQT80", &ambiguous_vwce()).await;
        let IsinLookup::Ambiguous(candidates) = answer else {
            panic!("several listings must be answered as several, got {answer:?}");
        };
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].provider_symbol, "VWCE.DE");
        assert_eq!(candidates[0].exch_code, "GY");
        assert_eq!(candidates[0].name, "Vanguard FTSE All-World");
        assert_eq!(candidates[1].provider_symbol, "VWCE.F", "every listing, not the first");
    }

    #[cfg(debug_assertions)]
    #[tokio::test]
    async fn an_ambiguous_isins_route_body_has_no_symbol_and_all_the_candidates() {
        // The wire shape, which is the half a caller acts on: three nulls and a list. A route
        // that answered a symbol here would be guessing, and a caller that could not tell an
        // ambiguous answer from a single one would pre-fill the wrong instrument.
        let body = resolve_isin("IE00BK5BQT80", &ambiguous_vwce())
            .await
            .into_body()
            .expect("several listings is a 200, not a 404");
        assert!(body.symbol.is_none(), "nothing may be picked for the caller");
        assert!(body.name.is_none());
        assert!(body.asset_type.is_none());
        assert_eq!(
            serde_json::to_value(&body).expect("the body serialises"),
            serde_json::json!({
                "symbol": null,
                "name": null,
                "asset_type": null,
                "candidates": [
                    {
                        "provider_symbol": "VWCE.DE",
                        "exch_code": "GY",
                        "mic": "XETR",
                        "name": "Vanguard FTSE All-World",
                    },
                    {
                        "provider_symbol": "VWCE.F",
                        "exch_code": "GF",
                        "mic": "XFRA",
                        "name": "Vanguard FTSE All-World",
                    },
                ],
            })
        );
    }

    #[test]
    fn three_outcomes_answer_three_statuses() {
        // The status decision, in one place: 200 for a single listing, 200 for several (the
        // request was answered), and 404 only when neither provider knows the ISIN.
        let resolved = IsinLookup::Resolved(AssetLookupResult {
            symbol: Some("VWCE".into()),
            name: Some("Vanguard FTSE All-World".into()),
            asset_type: Some("ETF".into()),
            candidates: Vec::new(),
        });
        let body = resolved.into_body().expect("one listing is a 200");
        assert_eq!(body.symbol.as_deref(), Some("VWCE"));
        assert_eq!(body.asset_type.as_deref(), Some("ETF"));
        assert!(body.candidates.is_empty(), "nothing to choose from when there is one listing");

        let ambiguous = IsinLookup::Ambiguous(vec![LookupCandidate {
            provider_symbol: "VWCE.DE".into(),
            exch_code: "GY".into(),
            mic: Some("XETR".into()),
            name: "Vanguard FTSE All-World".into(),
        }]);
        assert!(ambiguous.into_body().is_some(), "several listings is still an answer");

        assert!(IsinLookup::NotFound.into_body().is_none(), "404 is the only answer with no body");
    }

    #[test]
    fn every_outcome_with_nothing_to_report_falls_through_to_the_second_provider() {
        // §7's taxonomy, whole. `NoUniversalId` and the three failures have nothing for the
        // route to say, so Yahoo is asked — §2's failover, unchanged. `Ambiguous` is the one
        // that used to be in this list and is not any more.
        for outcome in [
            ResolveOutcome::NoUniversalId,
            ResolveOutcome::UnknownSymbol,
            ResolveOutcome::ProviderDown,
            ResolveOutcome::RateLimited { retry_after: None },
        ] {
            assert!(
                answer_from_outcome("IE00BK5BQT80", Some(outcome.clone())).is_none(),
                "{outcome:?} leaves nothing to report"
            );
        }
        assert!(
            answer_from_outcome("IE00BK5BQT80", None).is_none(),
            "an empty batch is no answer either"
        );
        assert!(
            matches!(
                answer_from_outcome("IE00BK5BQT80", Some(ResolveOutcome::Ambiguous(Vec::new()))),
                Some(IsinLookup::Ambiguous(_))
            ),
            "an ambiguous outcome is reported, not delegated"
        );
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
        let out = resolve_isin("US0378331005", &r).await.into_body().expect("resolved");
        assert_eq!(out.symbol.as_deref(), Some("AAPL"));
        assert_eq!(out.name.as_deref(), Some("Apple Inc"), "the provider's name, not the ISIN");
        assert_eq!(out.asset_type.as_deref(), Some("STOCK"));
        assert!(out.candidates.is_empty(), "one listing has nothing to choose from");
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
        let out = resolve_isin("IE00BK5BQT80", &r).await.into_body().expect("resolved");
        assert_eq!(out.symbol.as_deref(), Some("VWCE"), "the label, not the provider's spelling");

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
        let out = resolve_isin("US0378331005", &r).await.into_body().expect("resolved");
        assert_eq!(out.symbol.as_deref(), Some("VWCE.DE"));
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
        let out = resolve_isin("IE00BK5BQT80", &r).await.into_body().expect("resolved");
        assert_eq!(out.asset_type.as_deref(), Some("ETF"));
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
        let out = resolve_isin("US0378331005", &r).await.into_body().expect("resolved");
        assert_eq!(out.name.as_deref(), Some("US0378331005"));
        assert_eq!(
            out.asset_type.as_deref(),
            Some("STOCK"),
            "no type is the default the route always used"
        );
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
