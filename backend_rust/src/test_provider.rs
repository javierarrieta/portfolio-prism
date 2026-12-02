//! A stand-in for the Yahoo chart API, compiled into both the library's unit-test
//! build and — via `#[path]` in `tests/common/mod.rs` — every integration-test
//! binary. One source, two consumers, nothing shipped in the release binary.
//!
//! It is a socket rather than a trait mock, deliberately. The defect that made every
//! foreign-currency number wrong in `v0.0.6-M5` was URL construction — the service
//! asked Yahoo for `EUR=USD` where Yahoo wants `EURUSD=X`. A trait mock would
//! bypass URL building and response parsing, which is the code that actually
//! failed. This walks both.
//!
//! Kept free of `crate::` paths on purpose: the integration-test include is a
//! different crate, so anything here that needed the app's own types could not be
//! shared. `offline_pricing_service()` in `lib.rs` is where the two meet.
//!
//! `allow(dead_code)`: this file is compiled into every test binary and the library's
//! own test build, and each consumer uses a subset. A subset is not dead code.
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;

/// Yahoo's own 404 envelope, copied from a live response so the failure path under
/// test is the one production sees. `chart.result` is a `Vec` in the deserialising
/// struct, so a real 404 never reaches the parser — the status check returns first,
/// exactly as it does against the live host.
///
/// `pub` because the classifier's own table asserts against this same body. Two copies of
/// a fixture described as "copied from a live response" is how the two drift apart.
pub const YAHOO_NOT_FOUND: &str = r#"{"chart":{"result":null,"error":{"code":"Not Found","description":"No data found, symbol may be delisted"}}}"#;

/// A Yahoo 5xx. It is a chart envelope whose `error.code` is *not* `Not Found`, so a
/// test that reaches an outage through this body also proves the classifier keys on the
/// status and the code together rather than on the envelope's presence.
///
/// `pub` for the same reason as [`YAHOO_NOT_FOUND`].
pub const YAHOO_UNAVAILABLE: &str = r#"{"chart":{"result":null,"error":{"code":"internal.server.error","description":"The service is temporarily unavailable"}}}"#;

/// A stand-in for the Yahoo chart API, on an ephemeral loopback port.
///
/// Four tests used to reach `query1.finance.yahoo.com` for real. One of them was a
/// provider-outage test whose own comment said the outage "is real whichever way the
/// request fails" — true, and also the suite depending on the public internet to pass.
/// This answers the same shapes without leaving the process: a canned chart for a symbol
/// registered with [`MockYahoo::serving`], and for anything else either Yahoo's own 404
/// envelope ([`MockYahoo::start`], a symbol the provider does not know) or a 503
/// ([`MockYahoo::unavailable`], the provider is down).
///
/// The two failure shapes are not interchangeable and the difference is production
/// behaviour, not test plumbing: `classify_chart_failure` turns the 404 envelope into
/// `NoData` (a 422 naming the symbol) and the 503 into `ProviderUnavailable` (a retryable
/// 503). A test that wants an outage must not take the 404 default.
///
/// A socket rather than a trait mock, deliberately. The defect that made every
/// foreign-currency number wrong in `v0.0.6-M5` was URL construction — the service
/// asked Yahoo for `EUR=USD` where Yahoo wants `EURUSD=X`. A trait mock would
/// bypass URL building and response parsing, which is the code that actually
/// failed. This walks both.
pub struct MockYahoo {
    base_url: String,
    stop: Arc<AtomicBool>,
    accept: Option<JoinHandle<()>>,
    paths: Arc<Mutex<Vec<String>>>,
}

impl MockYahoo {
    /// Every symbol answers 404, as Yahoo answers one it does not know. That is
    /// `NoData` to the pricing layer, **not** an outage — a test that means "the
    /// provider is down" wants [`MockYahoo::unavailable`].
    pub fn start() -> Self {
        Self::build([], "404 Not Found", YAHOO_NOT_FOUND)
    }

    /// Every symbol answers `503 Service Unavailable` with a Yahoo 5xx body — a provider
    /// that is down, which the pricing layer reports as `ProviderUnavailable` and the tax
    /// report as a retryable 503.
    ///
    /// This is the hermetic stand-in for the case a refused connection would otherwise
    /// require. A closed port is not usable as a seam: `fetch_with_retry` would retry it
    /// three times with backoff, seconds per call, and the request never reaches response
    /// parsing at all.
    pub fn unavailable() -> Self {
        Self::build([], "503 Service Unavailable", YAHOO_UNAVAILABLE)
    }

    /// Each `(symbol, body)` answers 200 with `body`; anything else answers 404.
    /// The body must be Yahoo's chart envelope, not a bare price.
    pub fn serving<const N: usize>(responses: [(&str, &str); N]) -> Self {
        Self::build(responses, "404 Not Found", YAHOO_NOT_FOUND)
    }

    /// Like [`MockYahoo::serving`], plus `(symbol, status, body)` entries that answer that
    /// status instead of the global miss shape.
    ///
    /// This exists for the two-dimensional case a single global miss cannot express: a
    /// symbol the provider has never heard of (404, which the pricing layer classifies as
    /// `NoData`) beside a pair whose provider is down (503, `ProviderUnavailable`), in one
    /// request. A route test needs both to reach a code path that classifies them
    /// differently — the tax report's open-lot probe.
    pub fn serving_with_miss_overrides<const N: usize, const M: usize>(
        responses: [(&str, &str); N],
        overrides: [(&str, &'static str, &'static str); M],
    ) -> Self {
        Self::build_inner(responses, "404 Not Found", YAHOO_NOT_FOUND, overrides)
    }

    fn build<const N: usize>(
        responses: [(&str, &str); N],
        miss_status: &'static str,
        miss_body: &'static str,
    ) -> Self {
        Self::build_inner::<N, 0>(responses, miss_status, miss_body, [])
    }

    fn build_inner<const N: usize, const M: usize>(
        responses: [(&str, &str); N],
        miss_status: &'static str,
        miss_body: &'static str,
        overrides: [(&str, &'static str, &'static str); M],
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("free loopback port");
        let port = listener.local_addr().expect("loopback addr").port();
        listener.set_nonblocking(true).expect("nonblocking accept");
        let stop = Arc::new(AtomicBool::new(false));
        let paths = Arc::new(Mutex::new(Vec::new()));
        let table: Arc<Vec<(String, String)>> = Arc::new(
            responses
                .into_iter()
                .map(|(symbol, body)| (symbol.to_string(), body.to_string()))
                .collect(),
        );
        let overrides: Arc<Vec<(String, &'static str, &'static str)>> = Arc::new(
            overrides
                .into_iter()
                .map(|(symbol, status, body)| (symbol.to_string(), status, body))
                .collect(),
        );

        let (stop_loop, paths_seen) = (stop.clone(), paths.clone());
        let accept = std::thread::spawn(move || loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    let (table, paths_seen) = (table.clone(), paths_seen.clone());
                    let overrides = overrides.clone();
                    // One thread per connection: the engine issues price and rate
                    // requests concurrently, and a serial accept loop would make
                    // two in-flight requests wait on each other.
                    std::thread::spawn(move || {
                        let mut stream = stream;
                        let line = {
                            let mut buf = String::new();
                            if BufReader::new(&stream).read_line(&mut buf).is_err() {
                                return;
                            }
                            buf
                        };
                        paths_seen.lock().unwrap().push(line.clone());
                        let (status, body) =
                            route_chart_request(&line, &table, &overrides, miss_status, miss_body);
                        let _ = write!(
                            stream,
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.flush();
                    });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if stop_loop.load(Ordering::Relaxed) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => break,
            }
        });

        Self {
            base_url: format!("http://127.0.0.1:{port}"),
            stop,
            accept: Some(accept),
            paths,
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Request lines answered so far. Lets a test assert the seam was walked rather
    /// than silently bypassed.
    #[allow(dead_code)]
    pub fn paths(&self) -> Vec<String> {
        self.paths.lock().unwrap().clone()
    }
}

/// The URL of a process-wide [`MockYahoo`] answering 404 for every symbol.
///
/// For files that build several rockets: the mock has to outlive each one, and a
/// per-test mock dropped while a rocket still holds it would leave the port closed.
/// One per integration-test binary is enough, and statics are never dropped, so the
/// accept thread simply ends with the process.
pub fn mock_pricing_url() -> &'static str {
    static MOCK: OnceLock<MockYahoo> = OnceLock::new();
    MOCK.get_or_init(MockYahoo::start).base_url()
}

impl Drop for MockYahoo {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.accept.take() {
            let _ = handle.join();
        }
    }
}

/// Every outbound pricing call is `/v8/finance/chart/<symbol>[?query]`, so the
/// symbol alone decides the response. A symbol that is not registered answers with the
/// mock's miss shape — Yahoo's 404 envelope, or the 503 of [`MockYahoo::unavailable`].
fn route_chart_request(
    line: &str,
    table: &[(String, String)],
    overrides: &[(String, &'static str, &'static str)],
    miss_status: &'static str,
    miss_body: &'static str,
) -> (&'static str, String) {
    let symbol = line
        .split("/chart/")
        .nth(1)
        .map(|rest| rest.split(['?', ' ']).next().unwrap_or(rest))
        .unwrap_or("");
    if let Some((_, body)) = table.iter().find(|(registered, _)| registered == symbol) {
        return ("200 OK", body.clone());
    }
    if let Some((_, status, body)) = overrides.iter().find(|(sym, _, _)| sym == symbol) {
        return (status, body.to_string());
    }
    (miss_status, miss_body.to_string())
}
