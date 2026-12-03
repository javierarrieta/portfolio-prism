//! Asset identity: an ISIN plus a venue, and the venue's mapping to a provider's dialect.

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
