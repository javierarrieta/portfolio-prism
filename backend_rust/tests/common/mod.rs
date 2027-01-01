//! The shared toolbox every integration-test binary includes with `mod common;`.
//!
//! It is one file serving twenty-odd binaries, so almost every binary leaves some of
//! it unused; `dead_code` is allowed for the whole module rather than function by
//! function, which is the only way a helper can be added without hunting down which
//! of the binaries will not call it.
//!
//! What belongs here is only what the integration suite needs and `src/` does not:
//! Rocket builders, and the `seed_*` fixtures. The database itself is not here —
//! [`test_pool`] is re-exported from `src/test_db.rs` rather than wrapped, so there is
//! one implementation of "a database this test owns alone" and one name for it. The
//! `seed_*` helpers stay here rather than moving into `src/test_db.rs` because no `src/`
//! unit test calls any of them: each writes its own `INSERT` against its own private
//! database, so moving them would relocate a single copy, not collapse two.
#![allow(dead_code)]

use backend_rust::agent::AgentConfig;
use backend_rust::auth::{AuthMode, OidcConfig, StartupConfig};
use backend_rust::backup::BackupConfig;
use backend_rust::db::DbPool;
use backend_rust::services::currency_service::CurrencyService;
use backend_rust::services::identity::{offline_identity_resolver, IdentityResolver};
use backend_rust::{build_rocket as lib_build_rocket, ensure_bootstrap_owner, get_cors_options};
use chrono::{DateTime, NaiveDate, Utc};
use rocket::http::{Header, HeaderMap, Status};
use rocket::local::asynchronous::Client;
use rocket::{Build, Rocket};
use serde_json::json;

// The mock lives in `src/test_provider.rs` so the library's own unit tests can use
// it too; this include compiles the same file into the integration-test binary.
#[path = "../../src/test_provider.rs"]
mod test_provider;

// Likewise `src/test_db.rs`: one implementation of "a database this test owns alone",
// shared by the unit suite and the integration suite rather than copied into each.
#[path = "../../src/test_db.rs"]
mod test_db;

// Each integration-test binary uses a subset of these; the ones it does not use are
// not dead code in the file, only in that binary.
#[allow(unused_imports)]
pub use test_provider::{MockYahoo, mock_pricing_url};

// Re-exported, not wrapped. These used to be one-line delegates to `test_db::`, each
// with a doc comment restating the doc comment it delegated to — two places to keep in
// sync and no behaviour in the middle. `pool_options` is the one the backup tests call
// directly, because a test that needs a *second* pool against the same database must
// build it the way the harness builds the first. The fourth delegate, `unique_caller`,
// is gone rather than re-exported: its only caller was `setup_db`, and a counted name
// is exactly what the call sites no longer need.
#[allow(unused_imports)]
pub use test_db::{pool_options, test_pool, test_pool_url};

/// Serializes `/mcp` dispatches across the tests in one binary.
///
/// `mount.rs` bounds concurrent `/mcp` requests with a **process-global** semaphore
/// (`MAX_CONCURRENT_MCP`, three) and `try_acquire`s rather than queueing, so an over-limit
/// request is answered 503 immediately. That is correct in production and wrong inside a
/// test run: `cargo test` runs every `#[tokio::test]` in a binary on parallel threads of one
/// process, and `mcp_mount_test.rs` alone holds 22 of them. Whichever request happens to
/// overlap three others is refused for a reason that has nothing to do with what it asserts,
/// and which one loses moves from run to run — it has been observed taking down two different
/// tests in `mcp_host_test.rs` with a 503 where a 200 and a 403 were expected.
///
/// Held across the dispatch, not the whole test: the slow half of every one of these tests is
/// `db_with_user`, which creates a database, and that stays parallel. Only the sub-second
/// request is serialized, which is enough because one request in flight can never exhaust
/// three permits.
pub static MCP_ROUTE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A `StartupConfig` asking for `disabled` mode, built through the injectable
/// environment source rather than by mutating the process environment (which is
/// `unsafe` in edition 2024 and racy across parallel tests).
pub fn disabled_config() -> StartupConfig {
    StartupConfig::from_env_with(&|key| (key == "AUTH_MODE").then(|| "disabled".to_string()))
        .expect("AUTH_MODE=disabled parses in a debug build")
}

/// An `OidcConfig` that parses but is never contacted: provider discovery is lazy,
/// so tests that only assert "no session means 401" need no provider.
pub fn oidc_cfg() -> OidcConfig {
    OidcConfig {
        issuer: "https://auth.example.invalid/application/o/pp".to_string(),
        client_id: "test-client".to_string(),
        client_secret: "test-secret".to_string(),
        redirect_uri: "https://pp.example.invalid/auth/callback".to_string(),
        post_logout_redirect_uri: "https://pp.example.invalid".to_string(),
        bootstrap_subj: None,
    }
}

/// A config that asks for OIDC, for the tests that must exercise the authenticated
/// path rather than the development shortcut.
#[allow(dead_code)] // not every integration-test binary needs the OIDC path
pub fn oidc_config() -> StartupConfig {
    StartupConfig {
        requested: backend_rust::auth::AuthRequest::Oidc,
        oidc: Some(oidc_cfg()),
        bootstrap_subj: None,
    }
}

/// Build the app running as `as_user` (development mode). Tests that need the
/// cookie path construct `AuthMode::Oidc(oidc_cfg())` themselves.
pub fn build_rocket(pool: DbPool, as_user: i64) -> Rocket<Build> {
    rocket_with_service(pool, offline_pricing_service(), as_user, offline_identity_resolver())
}

/// `build_rocket` with pricing pointed at a specific provider URL — normally a
/// [`MockYahoo::serving`] with canned data, rather than the plain 404 the default
/// mock gives. `build_rocket` is already offline; this is for tests that need the
/// provider to answer *something*.
#[allow(dead_code)]
pub fn build_rocket_pricing(pool: DbPool, as_user: i64, base_url: &str) -> Rocket<Build> {
    rocket_with_service(
        pool,
        CurrencyService::with_base_url(base_url),
        as_user,
        offline_identity_resolver(),
    )
}

#[allow(dead_code)]
/// A `CurrencyService` whose provider is the local 404 mock. Every test rocket uses
/// this; `scripts/check_pricing_seam.sh` fails the build if one does not.
pub fn offline_pricing_service() -> CurrencyService {
    CurrencyService::with_base_url(mock_pricing_url())
}

/// `build_rocket` with an identity resolver a test supplies.
///
/// The resolver is a Rocket managed value, so it can only enter through `build_rocket` —
/// `std::env::set_var` is not a seam, and Rocket refuses a second `.manage` of a type it
/// already holds. Every other `build_*` here passes [`offline_identity_resolver`], which
/// answers every ISIN with `ProviderDown`: the honest "no network here" answer, and the one
/// that must never fail a write.
#[allow(dead_code)]
pub fn build_rocket_with_identity(
    pool: DbPool,
    as_user: i64,
    resolver: impl IdentityResolver + 'static,
) -> Rocket<Build> {
    rocket_with_service(pool, offline_pricing_service(), as_user, std::sync::Arc::new(resolver))
}

#[allow(dead_code)]
fn rocket_with_service(
    pool: DbPool,
    currency_service: CurrencyService,
    as_user: i64,
    identity: std::sync::Arc<dyn IdentityResolver>,
) -> Rocket<Build> {
    let cors = get_cors_options(vec!["http://localhost:5173".to_string()]);
    #[cfg(debug_assertions)]
    let mode = AuthMode::Disabled { as_user };
    lib_build_rocket(
        pool,
        currency_service,
        identity,
        cors,
        mode,
        BackupConfig::default(),
        AgentConfig::default(),
    )
}

/// `build_rocket` with a specific `BackupConfig`. There is no other way to set the
/// flag in a test: `std::env::set_var` is `unsafe` in edition 2024 and racy across
/// parallel tests, and Rocket refuses a second `.manage` of a type it already
/// holds — so the value has to enter through `build_rocket`, which is exactly what
/// this exercises.
#[allow(dead_code)]
pub fn build_rocket_with_backup_config(
    pool: DbPool,
    as_user: i64,
    backup_cfg: BackupConfig,
) -> Rocket<Build> {
    let cors = get_cors_options(vec!["http://localhost:5173".to_string()]);
    #[cfg(debug_assertions)]
    let mode = AuthMode::Disabled { as_user };
    lib_build_rocket(
        pool,
        offline_pricing_service(),
        offline_identity_resolver(),
        cors,
        mode,
        backup_cfg,
        AgentConfig::default(),
    )
}

/// `build_rocket` with a specific `AgentConfig`. Same reason as
/// `build_rocket_with_backup_config`: the environment is not a test seam, so whether
/// `/mcp` is mounted has to be settable through the builder.
#[allow(dead_code)]
pub fn build_rocket_with_agent_config(
    pool: DbPool,
    as_user: i64,
    agent_cfg: AgentConfig,
) -> Rocket<Build> {
    let cors = get_cors_options(vec!["http://localhost:5173".to_string()]);
    #[cfg(debug_assertions)]
    let mode = AuthMode::Disabled { as_user };
    lib_build_rocket(
        pool,
        offline_pricing_service(),
        offline_identity_resolver(),
        cors,
        mode,
        BackupConfig::default(),
        agent_cfg,
    )
}

/// Build the app in OIDC mode — the mode production runs in, and the only one in
/// which unauthenticated requests are actually denied.
pub fn build_rocket_oidc(pool: DbPool) -> Rocket<Build> {
    let currency_service = offline_pricing_service();
    let cors = get_cors_options(vec!["http://localhost:5173".to_string()]);
    lib_build_rocket(
        pool,
        currency_service,
        offline_identity_resolver(),
        cors,
        AuthMode::Oidc(oidc_cfg()),
        BackupConfig::default(),
        AgentConfig::default(),
    )
}

/// Build in OIDC mode with an explicit origin allowlist, for the tests that care
/// about how CORS and authentication are ordered.
#[allow(dead_code)]
pub fn build_rocket_oidc_with_cors(pool: DbPool, origins: Vec<String>) -> Rocket<Build> {
    let currency_service = offline_pricing_service();
    let cors = get_cors_options(origins);
    lib_build_rocket(
        pool,
        currency_service,
        offline_identity_resolver(),
        cors,
        AuthMode::Oidc(oidc_cfg()),
        BackupConfig::default(),
        AgentConfig::default(),
    )
}

/// The session header a test sends to be taken as authenticated.
///
/// In `disabled` mode the id inside the cookie is ignored — `build_rocket` names the
/// caller — but the auth fairing still refuses a request that carries no session at all
/// (`tests/backup_test.rs::capabilities_requires_a_session`), so every request needs one.
#[allow(dead_code)]
pub fn session_header() -> Header<'static> {
    let (name, value) = session_cookie(1, 0);
    Header::new(name, value)
}

/// `POST /api/backup/restore?mode=<mode>` with `bundle` as the body, answered with the
/// two halves of the retry contract kept apart: the status and the headers.
///
/// The body is dropped on purpose. What a concurrency test has to assert is that a
/// `503` came with `Retry-After`, and the only way to hold a header after the status has
/// been read is to copy it out of the response before it is consumed. The body shape is
/// pinned by `tests/backup_test.rs::a_lock_is_a_503_that_says_when_to_retry`.
///
/// `mode` is a parameter rather than baked in because the two modes race differently:
/// `replace` deletes the caller's rows and so is the one that can abort, and `copy`
/// writes disjoint rows and so is the one that must not.
#[allow(dead_code)]
pub async fn post_restore(
    client: &Client,
    mode: &str,
    bundle: &str,
) -> (Status, HeaderMap<'static>) {
    let res = client
        .post(format!("/api/backup/restore?mode={mode}"))
        .header(session_header())
        .header(rocket::http::ContentType::JSON)
        // `LocalRequest::body` takes `Into<Vec<u8>>`, which `&str` satisfies directly.
        .body(bundle)
        .dispatch()
        .await;
    let status = res.status();
    // A response borrows its own headers, so the map is rebuilt with owned strings —
    // that is the only way the caller can still hold it after the response is gone.
    let mut headers: HeaderMap<'static> = HeaderMap::new();
    for header in res.headers().iter() {
        headers.add(Header::new(
            header.name().to_string(),
            header.value().to_string(),
        ));
    }
    (status, headers)
}

/// The smallest bundle that passes validation: one portfolio, one asset, one
/// transaction. `name` is the only string in it a test can point at.
///
/// Moved here from `tests/backup_test.rs` when `tests/restore_concurrency_test.rs`
/// needed the same fixture: two copies of a bundle shape is how one test starts
/// restoring a file the other one never sends.
#[allow(dead_code)]
pub fn bundle_json(name: &str) -> String {
    json!({
        "format": "portfolio-prism-backup",
        "schema_version": 1,
        "created_at": "2026-11-13T00:00:00Z",
        "portfolios": [{
            "ref": "p1", "name": name, "description": null,
            "currency": "USD", "base_currency": "USD",
            "assets": [{
                "ref": "a1", "symbol": "AAPL", "name": "Apple", "asset_type": "STOCK",
                "sector": null, "currency": "USD", "isin": null,
                "transactions": [{ "type": "BUY", "quantity": "10.0", "price": "150.00",
                                   "fee": "1.00", "date": "2024-01-15T00:00:00Z" }]
            }]
        }]
    })
    .to_string()
}

/// A bundle with `portfolios` portfolios, each carrying `assets` assets of
/// `transactions` transactions each — the shape a real account has, and the only way to
/// make two restores overlap long enough for a race to be more than a coincidence.
///
/// Refs are unique across the whole bundle (`p{i}`, `a{i}_{j}`) because validation
/// refuses a repeated ref anywhere in a file, not just within one portfolio.
#[allow(dead_code)]
pub fn bundle_with_size(portfolios: usize, assets: usize, transactions: usize) -> String {
    let portfolios_json: Vec<serde_json::Value> = (0..portfolios)
        .map(|i| {
            let assets_json: Vec<serde_json::Value> = (0..assets)
                .map(|j| {
                    let txs: Vec<serde_json::Value> = (0..transactions)
                        .map(|_| {
                            json!({ "type": "BUY", "quantity": "1.0", "price": "10.00",
                                    "fee": "0.00", "date": "2024-01-15T00:00:00Z" })
                        })
                        .collect();
                    json!({
                        "ref": format!("a{i}_{j}"), "symbol": format!("S{i}_{j}"),
                        "name": "A", "asset_type": "STOCK", "sector": null,
                        "currency": "USD", "isin": null, "transactions": txs,
                    })
                })
                .collect();
            json!({
                "ref": format!("p{i}"), "name": format!("P{i}"), "description": null,
                "currency": "USD", "base_currency": "USD", "assets": assets_json,
            })
        })
        .collect();
    json!({
        "format": "portfolio-prism-backup",
        "schema_version": 1,
        "created_at": "2026-11-13T00:00:00Z",
        "portfolios": portfolios_json,
    })
    .to_string()
}

/// A private, freshly migrated database for one test, and the id of a user in it.
///
/// The user is [`seed_user`]'s, not the bootstrap placeholder. A test that owns rows
/// needs a `users.id` for `portfolios.owner_id` to point at and does not care which;
/// a test whose subject *is* the startup identity says so with [`db_with_placeholder`].
///
/// Replaces `setup_db(&cfg)` plus the `DEFAULT_USER` constant, both of which assumed
/// the placeholder row was always `id = 1`. Here the id is the one the insert
/// returned, so the fixture cannot drift from the database.
pub async fn db_with_user(caller: &str) -> (DbPool, i64) {
    let pool = test_pool(caller).await;
    let user = seed_user(&pool, "test-subject").await;
    (pool, user)
}

/// A database exactly as `main` leaves one: migrated, then [`ensure_bootstrap_owner`].
///
/// For the tests whose subject is that startup step and nothing else: `finalise_auth`
/// in `disabled` mode reads the placeholder's id, `tests/startup_test.rs` pins the
/// ownership backfill, and `tests/auth_test.rs` exercises the handover. `cfg` decides
/// only whether the placeholder is *claimable*, exactly as at startup.
///
/// An ordinary test wants [`db_with_user`] instead; a fixture that seeds its own user
/// has one less piece of startup policy to know about.
pub async fn db_with_placeholder(caller: &str, cfg: &StartupConfig) -> DbPool {
    let pool = test_pool(caller).await;
    ensure_bootstrap_owner(&pool, cfg)
        .await
        .expect("bootstrap owner");
    pool
}

/// The id of the bootstrap placeholder owner, or `None` when the row is not there.
///
/// `DEFAULT_USER = 1` was the SQLite suite's assumption: the placeholder was always
/// the first row of a database whose identity restarted at 1. Postgres gives the same
/// answer today and nothing guarantees it, so the id comes from the row.
///
/// `Option` rather than a panic because "the placeholder is gone" is a state three
/// tests assert on — a handover consumes the row in place — and not a harness failure.
pub async fn placeholder_id(pool: &DbPool) -> Option<i64> {
    sqlx::query_as::<_, (i64,)>("SELECT id FROM users WHERE issuer = $1 AND subj = $2")
        .bind(backend_rust::PLACEHOLDER_ISSUER)
        .bind(backend_rust::PLACEHOLDER_SUBJ)
        .fetch_optional(pool)
        .await
        .expect("the users table is readable")
        .map(|row| row.0)
}

/// A session cookie pair for `LocalRequest::private_cookie`.
pub fn session_cookie(uid: i64, tv: i64) -> (&'static str, String) {
    (
        backend_rust::auth::session::SESSION_COOKIE,
        backend_rust::auth::session::value(uid, tv, backend_rust::auth::session::expiry_now()),
    )
}

/// A session cookie that is already expired, with a matching token version.
#[allow(dead_code)]
pub fn expired_session_cookie(uid: i64, tv: i64) -> (&'static str, String) {
    (
        backend_rust::auth::session::SESSION_COOKIE,
        backend_rust::auth::session::value(uid, tv, 1_000_000),
    )
}

/// Create a user row and return its id.
#[allow(dead_code)]
pub async fn seed_user(pool: &DbPool, subj: &str) -> i64 {
    let res = sqlx::query_as::<_, (i64,)>(
        "INSERT INTO users (issuer, subj, email, name, created_at) \
         VALUES ('https://auth.example.invalid', $1, 'user@example.com', $2, now()) \
         RETURNING id",
    )
    .bind(subj)
    .bind(format!("User {subj}"))
    .fetch_one(pool)
    .await
    .unwrap();
    res.0
}

/// Create a portfolio owned by `owner_id`.
#[allow(dead_code)]
pub async fn seed_portfolio(pool: &DbPool, owner_id: i64, name: &str, currency: &str) -> i64 {
    let res = sqlx::query_as::<_, (i64,)>(
        "INSERT INTO portfolios (name, description, currency, base_currency, owner_id) VALUES ($1, $2, $3, $4, $5) RETURNING id"
    )
    .bind(name)
    .bind(None::<String>)
    .bind(currency)
    .bind(currency)
    .bind(owner_id)
    .fetch_one(pool)
    .await
    .unwrap();
    res.0
}

#[allow(dead_code)]
pub async fn seed_asset(pool: &DbPool, portfolio_id: i64, symbol: &str, name: &str) -> i64 {
    let res = sqlx::query_as::<_, (i64,)>(
        "INSERT INTO assets (portfolio_id, symbol, name, asset_type, currency) VALUES ($1, $2, $3, $4, 'USD') RETURNING id"
    )
    .bind(portfolio_id)
    .bind(symbol)
    .bind(name)
    .bind("STOCK")
    .fetch_one(pool)
    .await
    .unwrap();
    res.0
}

/// An asset with no identity row — the state a venue edit is the fix for. The caller gets
/// both ids: the route path needs the portfolio, and the assertions need the asset.
#[allow(dead_code)]
pub async fn seed_asset_for_edit(pool: &DbPool, uid: i64, symbol: &str) -> (i64, i64) {
    let pid = seed_portfolio(pool, uid, "P", "EUR").await;
    let aid = seed_asset(pool, pid, symbol, symbol).await;
    (pid, aid)
}

/// An asset carrying the identity columns 1a added, for tests that resolve rather than price.
#[allow(dead_code)]
pub async fn seed_asset_identity(
    pool: &DbPool,
    portfolio_id: i64,
    symbol: &str,
    name: &str,
    isin: Option<&str>,
    exchange: Option<&str>,
) -> i64 {
    let res = sqlx::query_as::<_, (i64,)>(
        "INSERT INTO assets (portfolio_id, symbol, name, asset_type, currency, isin, exchange)
         VALUES ($1, $2, $3, 'STOCK', 'USD', $4, $5) RETURNING id",
    )
    .bind(portfolio_id).bind(symbol).bind(name).bind(isin).bind(exchange)
    .fetch_one(pool).await.unwrap();
    res.0
}

/// One identity row. `source` is the column's own vocabulary (`isin+venue`, `isin-unique`,
/// `human`) — the CHECK in 0007 refuses anything else, which is the point of passing it here.
#[allow(dead_code)]
pub async fn seed_identity(
    pool: &DbPool, asset_id: i64, provider: &str, provider_symbol: &str, source: &str,
) {
    sqlx::query(
        "INSERT INTO asset_pricing_identity (asset_id, provider, provider_symbol, source)
         VALUES ($1, $2, $3, $4)
         ON CONFLICT (asset_id, provider) DO UPDATE
           SET provider_symbol = EXCLUDED.provider_symbol, source = EXCLUDED.source",
    )
    .bind(asset_id).bind(provider).bind(provider_symbol).bind(source)
    .execute(pool).await.unwrap();
}

/// `seed_asset` hardcodes `'USD'`, which is why no fixture in the suite could tell a
/// correct dated-FX implementation from the broken one: the asset currency and the
/// portfolio base currency were always the same string, so every conversion was a
/// no-op. Multi-currency tests use this instead.
#[allow(dead_code)]
pub async fn seed_asset_currency(
    pool: &DbPool,
    portfolio_id: i64,
    symbol: &str,
    name: &str,
    currency: &str,
) -> i64 {
    let res = sqlx::query_as::<_, (i64,)>(
        "INSERT INTO assets (portfolio_id, symbol, name, asset_type, currency) VALUES ($1, $2, $3, $4, $5) RETURNING id"
    )
    .bind(portfolio_id)
    .bind(symbol)
    .bind(name)
    .bind("STOCK")
    .bind(currency)
    .fetch_one(pool)
    .await
    .unwrap();
    res.0
}

/// The text a fixture stores for a float, computed here rather than by the database.
///
/// `quantity`, `price` and `fee` are `text` columns holding a decimal as a string —
/// that is the whole storage policy (spec §3), and it is why a float has no business
/// being bound to them. Binding one anyway worked on SQLite only because SQLite applies
/// the column's TEXT affinity to the incoming REAL, and its float-to-text rule always
/// keeps a decimal point: `100.0` stored as `"100.0"`. Postgres sends the parameter as
/// `float8` and takes the implicit assignment cast, whose rule drops it: `100.0`
/// becomes `"100"`. Same number, different string, and the string is what the API
/// echoes back — so a fixture that let the database do the conversion changed the
/// response body while changing engines.
///
/// `{:?}` is Rust's shortest round-trip float formatting, which keeps a decimal point on
/// integral values exactly as SQLite's affinity did, so the stored text — and therefore
/// the JSON — is unchanged by the switch. `Display` (`{}`) would not: it prints `100`.
fn dec(value: f64) -> String {
    format!("{value:?}")
}

#[allow(dead_code)]
pub async fn seed_transaction(
    pool: &DbPool,
    asset_id: i64,
    tx_type: &str,
    qty: f64,
    price: f64,
    fee: f64,
) -> i64 {
    let date = DateTime::parse_from_rfc3339("2024-06-15T00:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let res = sqlx::query_as::<_, (i64,)>(
        "INSERT INTO transactions (asset_id, type, quantity, price, fee, date, provenance_portfolio_id) VALUES ($1, $2, $3, $4, $5, $6, (SELECT portfolio_id FROM assets WHERE id = $1)) RETURNING id"
    )
    .bind(asset_id)
    .bind(tx_type)
    .bind(dec(qty))
    .bind(dec(price))
    .bind(dec(fee))
    .bind(date)
    .fetch_one(pool)
    .await
    .unwrap();
    res.0
}
#[allow(dead_code)]
pub async fn seed_transaction_at(
    pool: &DbPool,
    asset_id: i64,
    tx_type: &str,
    qty: f64,
    price: f64,
    fee: f64,
    date: &str,
) -> i64 {
    let date = DateTime::parse_from_rfc3339(date)
        .unwrap()
        .with_timezone(&Utc);
    let res = sqlx::query_as::<_, (i64,)>(
        "INSERT INTO transactions (asset_id, type, quantity, price, fee, date, provenance_portfolio_id) VALUES ($1, $2, $3, $4, $5, $6, (SELECT portfolio_id FROM assets WHERE id = $1)) RETURNING id"
    )
    .bind(asset_id)
    .bind(tx_type)
    .bind(dec(qty))
    .bind(dec(price))
    .bind(dec(fee))
    .bind(date)
    .fetch_one(pool)
    .await
    .unwrap();
    res.0
}

/// Like `seed_transaction_at`, but with an explicit provenance portfolio: the state a
/// move leaves behind, set at insert because the 0010 trigger refuses to rewrite it.
#[allow(clippy::too_many_arguments)]
#[allow(dead_code)]
pub async fn seed_transaction_with_provenance(
    pool: &DbPool,
    asset_id: i64,
    tx_type: &str,
    qty: f64,
    price: f64,
    fee: f64,
    date: &str,
    provenance_portfolio_id: i64,
) -> i64 {
    let date = DateTime::parse_from_rfc3339(date)
        .unwrap()
        .with_timezone(&Utc);
    let res = sqlx::query_as::<_, (i64,)>(
        "INSERT INTO transactions (asset_id, type, quantity, price, fee, date, provenance_portfolio_id) VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id"
    )
    .bind(asset_id)
    .bind(tx_type)
    .bind(dec(qty))
    .bind(dec(price))
    .bind(dec(fee))
    .bind(date)
    .bind(provenance_portfolio_id)
    .fetch_one(pool)
    .await
    .unwrap();
    res.0
}

/// One stored close, for one asset. The pricing layer reads `asset_prices` before the
/// provider, so a seeded row is what makes a test hermetic. Which row is needed depends on
/// the path:
///
/// * `get_price` answers only from a row whose `date`
///   equals the date asked for, and today's tax-summary route asks for
///   `Utc::now().date_naive()`. Seed **exactly today** or the provider is called.
/// * The dated series path is governed by `stored_window_is_fresh`,
///   which accepts any row within
///   `PRICE_WINDOW_FRESH_DAYS` of the date asked for.
///
/// Do not assume the window rule covers a `get_price` call: a row two days old satisfies
/// the window and still reaches Yahoo.
///
/// Keyed by the asset, not by a spelling. A fixture that seeded `"AAA"` and a report that
/// asked the provider for `"AAA.DE"` used to describe two different histories for one
/// instrument; here the spelling is not part of the key at all, which is the property the
/// split exists to give.
#[allow(dead_code)]
pub async fn seed_price(pool: &DbPool, asset_id: i64, date: NaiveDate, close: &str) {
    sqlx::query(
        "INSERT INTO asset_prices (asset_id, date, close_price) VALUES ($1, $2, $3)
             ON CONFLICT (asset_id, date) DO UPDATE SET close_price = excluded.close_price",
    )
    .bind(asset_id)
    .bind(date)
    .bind(close)
    .execute(pool)
    .await
    .unwrap();
}

/// One stored pair rate, keyed the way `fx_rates` holds it: currency codes, never the
/// provider's ticker. `get_rate` reads this table before the provider, so a seeded pair is
/// what makes a conversion hermetic.
///
/// Both codes are upper-cased here, because every reader upper-cases them (`rates_from_db`
/// does it itself so the writer's canonical form is the one read back). A lower-case seed
/// would land a row no reader asks for — a fixture that keeps compiling and seeds nothing,
/// which is the failure this normalisation exists to prevent.
#[allow(dead_code)]
pub async fn seed_rate(pool: &DbPool, from: &str, to: &str, date: NaiveDate, close: &str) {
    sqlx::query(
        "INSERT INTO fx_rates (currency_from, currency_to, date, close_price)
         VALUES ($1, $2, $3, $4)
             ON CONFLICT (currency_from, currency_to, date) DO UPDATE
                 SET close_price = excluded.close_price",
    )
    .bind(from.to_uppercase())
    .bind(to.to_uppercase())
    .bind(date)
    .bind(close)
    .execute(pool)
    .await
    .unwrap();
}

/// A close for one asset on every calendar day in `[start, end]`. Dense on purpose: the
/// pricing layer answers from the database only when the newest stored row is within
/// `PRICE_WINDOW_FRESH_DAYS` of the date asked for, so a sparse seed reaches the
/// provider and the test is no longer hermetic. `analytics_test.rs`'s own fixture skips
/// weekends for the opposite reason — to exercise the gap — and that is why this one is
/// shared rather than copied.
#[allow(dead_code)]
pub async fn seed_daily_prices(pool: &DbPool, asset_id: i64, start: &str, end: &str, close: &str) {
    let mut day = NaiveDate::parse_from_str(start, "%Y-%m-%d").unwrap();
    let last = NaiveDate::parse_from_str(end, "%Y-%m-%d").unwrap();
    while day <= last {
        seed_price(pool, asset_id, day, close).await;
        day = day.succ_opt().expect("a date has a successor");
    }
}

/// Pin split auto-detection for `asset_id` so `sync_splits_for_asset` returns on its
/// throttle instead of fetching.
///
/// Keyed on the **asset**, not the symbol (#38): a symbol-level row let the first
/// asset holding a symbol suppress every other asset holding it for 30 days, while
/// which splits get inserted is decided by the calling asset's own history.
///
/// `covered_from` is set to [`FULLY_COVERED`] rather than left NULL, because NULL now
/// means "synced while the asset had no transactions" — which does not suppress a
/// sync for an asset that has since gained one.
///
/// The bound value must be a *bare* date: `sync_splits_for_asset` parses this column
/// with `NaiveDate::parse_from_str(.., "%Y-%m-%d")`, which rejects trailing input, so
/// `datetime('now')` — a datetime string — fails the parse, falls through the throttle
/// and fetches from the provider. Do not "simplify" the bind back to a SQL datetime
/// function.
#[allow(dead_code)]
pub async fn seed_split_sync(pool: &DbPool, asset_id: i64) {
    sqlx::query(
        "INSERT INTO split_sync (asset_id, last_synced_at, covered_from) VALUES ($1, $2, $3) \
         ON CONFLICT (asset_id) DO UPDATE SET last_synced_at = EXCLUDED.last_synced_at, \
                                              covered_from   = EXCLUDED.covered_from",
    )
    .bind(asset_id)
    .bind(Utc::now().date_naive())
    .bind(FULLY_COVERED)
    .execute(pool)
    .await
    .unwrap();
}

/// Far enough back that no fixture transaction can predate it, so the coverage half
/// of the throttle condition holds and the seeded row actually suppresses a sync.
pub const FULLY_COVERED: NaiveDate = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
