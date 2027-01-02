//! The `/mcp` door: who gets in, and what the gate does once they are inside.
//!
//! The first section is the one that matters. `/mcp` sits outside `/api/`, so `AuthFairing`
//! does not cover it and the route is unauthenticated by default — the whole protection is
//! the bearer check inside `agent::mount`. A test that only proves "a good token works"
//! would leave the dangerous direction unproven, so both directions are asserted:
//!
//! - no token, and a **session cookie instead of a token**, are both refused;
//! - a good token reaches the tools, and its scopes are the ceiling on what it can call.
//!
//! The last test is the design's headline scenario end to end: an agent stages with a
//! token, a human approves with a session, the agent applies, and only then do rows exist.

use backend_rust::agent::staging;
use backend_rust::auth::pat;
use backend_rust::services::identity::{Candidate, FakeResolver, ResolveOutcome};
use rocket::http::{ContentType, Header, Status};
use rocket::local::asynchronous::Client;
use serde_json::{json, Value};

mod common;
use common::{
    build_rocket, build_rocket_oidc, build_rocket_with_agent_config, build_rocket_with_identity,
    db_with_user,
};

async fn client(caller: &str) -> (sqlx::PgPool, i64, Client) {
    let (pool, user) = db_with_user(caller).await;
    let rocket = build_rocket(pool.clone(), user);
    (pool, user, Client::tracked(rocket).await.unwrap())
}

/// Mint a token directly — the UI path is `POST /api/tokens` and is covered in `pat_test`.
async fn token(pool: &sqlx::PgPool, user: i64, scopes: &[&str]) -> String {
    let owned: Vec<String> = scopes.iter().map(|s| s.to_string()).collect();
    pat::mint(pool, user, "test", &owned, None)
        .await
        .unwrap()
        .secret
}

async fn rpc(client: &Client, body: Value, bearer: Option<&str>) -> (Status, Value) {
    // The route's concurrency bound is process-global; see `common::MCP_ROUTE_LOCK`.
    let _slot = common::MCP_ROUTE_LOCK.lock().await;
    let mut req = client
        .post("/mcp")
        .header(ContentType::JSON)
        .header(Header::new("Accept", "application/json, text/event-stream"));
    if let Some(secret) = bearer {
        req = req.header(Header::new("Authorization", format!("Bearer {secret}")));
    }
    let res = req.body(body.to_string()).dispatch().await;
    let status = res.status();
    let text = res.into_string().await.unwrap_or_default();
    // A body that is not JSON stays visible rather than panicking the assertion away.
    let parsed = serde_json::from_str(&text).unwrap_or_else(|_| json!({"raw": text}));
    (status, parsed)
}

fn initialize(id: u8) -> Value {
    json!({
        "jsonrpc": "2.0", "id": id, "method": "initialize",
        "params": {
            "protocolVersion": "2026-07-28",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "0"}
        }
    })
}

fn call(id: u8, tool: &str, args: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
           "params": {"name": tool, "arguments": args}})
}

/// The text payload of a `tools/call` result, parsed back into JSON.
fn payload(response: &Value) -> Value {
    let text = response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    serde_json::from_str(text).unwrap_or_else(|_| json!({"raw": text}))
}

// --- where the door is -------------------------------------------------------------

#[tokio::test]
async fn mcp_is_mounted_at_the_root_and_not_under_api() {
    // The prefix is the entire protection, and getting it wrong is easy: this route was
    // first added to the `/api` mount list, which served it at `/api/mcp` — inside
    // `AuthFairing`'s prefix, where a session cookie would authenticate it and every scope
    // check would become optional. It answered 404 there, which is the only way that
    // mistake announces itself.
    //
    // So this asserts the shape rather than the behaviour: exactly one `/mcp`, at the root,
    // and nothing under `/api` that looks like it.
    let (pool, _) = db_with_user("mcp_prefix").await;
    let rocket = build_rocket(pool, 1).ignite().await.expect("rocket ignites");
    let paths: Vec<String> = rocket
        .routes()
        .map(|r| format!("{} {}", r.method.as_str(), r.uri))
        .collect();

    let at_root: Vec<&String> = paths
        .iter()
        .filter(|p| p.ends_with(" /mcp") && p.starts_with("POST /mcp"))
        .collect();
    assert_eq!(at_root.len(), 1, "exactly one POST /mcp, got {paths:?}");
    assert!(
        !paths.iter().any(|p| p.contains(" /api/mcp")),
        "/mcp must not be under /api: {paths:?}"
    );
}

// --- the door ----------------------------------------------------------------------

#[tokio::test]
async fn mcp_refuses_a_request_with_no_credential() {
    let (_pool, _user, client) = client("mcp_no_cred").await;
    let (status, _) = rpc(&client, initialize(1), None).await;
    assert_eq!(status, Status::Unauthorized, "an anonymous /mcp call must not reach a tool");
}

#[tokio::test]
async fn mcp_refuses_a_session_cookie() {
    // THE test for this module, and it only counts if it runs in the mode where a session
    // cookie is a credential at all.
    //
    // `build_rocket` runs in `AuthMode::Disabled`, and `resolve_caller` reads the cookie in
    // the `AuthMode::Oidc` arm only (`auth/guard.rs`) — so a request built there cannot
    // carry a session-shaped credential, and a regression that made `/mcp` honour
    // `pp_session` in production would leave a disabled-mode test green. This one ignites
    // the OIDC builder, attaches a **real, decryptable** `pp_session` for a user that
    // exists, and sends no bearer. If the route ever fell back to the session, this is the
    // assertion that fires.
    let (pool, user) = db_with_user("mcp_cookie").await;
    let client = Client::tracked(build_rocket_oidc(pool))
        .await
        .expect("valid rocket");

    // `/mcp` honours no credential it was not given, and the route takes a concurrency slot
    // before it authenticates — see `common::MCP_ROUTE_LOCK`.
    let _slot = common::MCP_ROUTE_LOCK.lock().await;
    let res = client
        .post("/mcp")
        .header(ContentType::JSON)
        .header(Header::new("Accept", "application/json, text/event-stream"))
        .private_cookie(common::session_cookie(user, 0))
        .body(initialize(1).to_string())
        .dispatch()
        .await;

    assert_eq!(
        res.status(),
        Status::Unauthorized,
        "a live session cookie must not authenticate /mcp; the scope model depends on it"
    );
}

#[tokio::test]
async fn mcp_refuses_a_request_with_no_credential_in_disabled_mode() {
    // Kept separate from the OIDC case rather than merged into it: in `AuthMode::Disabled`
    // every `/api` route answers as the named user with no credential at all, so this
    // proves `/mcp` does not inherit that shortcut. It is a weaker claim than the one above
    // and it used to stand in for it.
    let (_pool, _user, client) = client("mcp_no_cred_disabled").await;
    let (status, _) = rpc(&client, initialize(1), None).await;
    assert_eq!(
        status,
        Status::Unauthorized,
        "a session must not authenticate /mcp; the route is outside AuthFairing's prefix"
    );
}

#[tokio::test]
async fn agent_mcp_mount_off_removes_the_route_entirely() {
    // `AGENT_MCP_MOUNT` is the operator's kill switch, and a documented lever that is not
    // wired is worse than none: an operator who sets it and still sees `/mcp` answering has
    // no way to learn that nothing happened. So the assertion is 404, not 403 — the surface
    // is gone, not disabled.
    let (pool, _user) = db_with_user("mcp_unmounted").await;
    let cfg = backend_rust::agent::AgentConfig {
        mcp_mount: false,
        ..Default::default()
    };
    let client = Client::tracked(build_rocket_with_agent_config(pool.clone(), 1, cfg))
        .await
        .expect("valid rocket");

    // The second half below reaches the route and so takes a slot; see `common::MCP_ROUTE_LOCK`.
    let _slot = common::MCP_ROUTE_LOCK.lock().await;
    let res = client
        .post("/mcp")
        .header(ContentType::JSON)
        .body(initialize(1).to_string())
        .dispatch()
        .await;
    assert_eq!(
        res.status(),
        Status::NotFound,
        "AGENT_MCP_MOUNT off must unmount, not merely refuse"
    );

    // And on, the default, it is there. Without this half the test above could be passed by
    // a route that never mounts at all.
    let on = Client::tracked(build_rocket(pool.clone(), 1))
        .await
        .expect("valid rocket");
    let res = on
        .post("/mcp")
        .header(ContentType::JSON)
        .body(initialize(1).to_string())
        .dispatch()
        .await;
    assert_ne!(
        res.status(),
        Status::NotFound,
        "the default must mount /mcp, or the surface is dark unless an operator knows to opt in"
    );
}

#[tokio::test]
async fn mcp_refuses_a_revoked_token_and_says_nothing_about_why() {
    let (pool, user, client) = client("mcp_revoked").await;
    let secret = token(&pool, user, &["read"]).await;
    let info = pat::list(&pool, user).await.unwrap();
    pat::revoke(&pool, user, info[0].id).await.unwrap();

    let (status, body) = rpc(&client, initialize(1), Some(&secret)).await;
    assert_eq!(status, Status::Unauthorized);
    // The refusal is the application's standard unauthenticated body and says nothing about
    // *why*: "revoked", "expired" and "never existed" have to stay indistinguishable to
    // whoever holds the string, or the endpoint confirms that a token id was real.
    assert_eq!(body, json!({"error": "unauthenticated"}));
}

#[tokio::test]
async fn a_valid_token_negotiates_and_lists_the_tools() {
    let (pool, user, client) = client("mcp_ok").await;
    let secret = token(&pool, user, &["read", "import"]).await;

    let (status, init) = rpc(&client, initialize(1), Some(&secret)).await;
    assert_eq!(status, Status::Ok, "body: {init}");
    assert!(
        init["result"]["serverInfo"]["name"].is_string(),
        "initialize must identify the server: {init}"
    );

    let (status, listed) = rpc(
        &client,
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
        Some(&secret),
    )
    .await;
    assert_eq!(status, Status::Ok);
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for expected in [
        "list_portfolios",
        "get_portfolio",
        "list_transactions",
        "get_tax_summary",
        "get_performance",
        "get_transaction_pnl",
        "lookup_asset",
        "stage_import",
        "apply_staged",
        "discard_staged",
        "get_staged",
    ] {
        assert!(names.contains(&expected), "{expected} missing from {names:?}");
    }

    // The write-ish tools say so, so a client that prompts can prompt.
    let tools = listed["result"]["tools"].as_array().unwrap();
    let stage = tools.iter().find(|t| t["name"] == "stage_import").unwrap();
    assert_eq!(
        stage["annotations"]["readOnlyHint"],
        json!(false),
        "stage_import must not claim to be read-only"
    );
    let list = tools.iter().find(|t| t["name"] == "list_portfolios").unwrap();
    assert_eq!(list["annotations"]["readOnlyHint"], json!(true));

    // Every tool's description is load-bearing: clients discover these by search, so a
    // description that does not say what the tool does is a tool that is never called.
    for t in tools {
        let name = t["name"].as_str().unwrap();
        let desc = t["description"].as_str().unwrap_or_default();
        assert!(
            desc.len() > 40,
            "{name}'s description is too thin to be discovered: {desc:?}"
        );
    }
}

#[tokio::test]
async fn a_read_token_cannot_call_an_import_tool() {
    let (pool, user, client) = client("mcp_scope").await;
    let secret = token(&pool, user, &["read"]).await;

    rpc(&client, initialize(1), Some(&secret)).await;
    let (status, resp) = rpc(
        &client,
        call(2, "stage_import", json!({"payload": {}})),
        Some(&secret),
    )
    .await;
    // A refusal is a tool result, not a protocol error: the call was well-formed and the
    // answer is "you may not". A protocol error invites an infinite identical retry.
    assert_eq!(status, Status::Ok);
    assert_eq!(payload(&resp)["error"], json!("scope_missing"));
}

// --- the gate, end to end ----------------------------------------------------------

#[tokio::test]
async fn an_agent_stages_a_human_approves_and_only_then_does_the_agent_write() {
    let (pool, user, client) = client("mcp_gate").await;
    let secret = token(&pool, user, &["read", "import"]).await;
    rpc(&client, initialize(1), Some(&secret)).await;

    let proposal = json!({
        "target": {"kind": "new", "name": "Depot", "base_currency": "EUR"},
        "assets": [{
            "symbol": "IWDA", "asset_type": "ETF",
            "transactions": [
                {"type": "BUY", "date": "2024-03-01", "quantity": "1.5", "price": "82.34", "fee": "0.00"}
            ]
        }]
    });

    // 1. stage
    let (_, resp) = rpc(
        &client,
        call(2, "stage_import", json!({"payload": proposal})),
        Some(&secret),
    )
    .await;
    let staged = payload(&resp);
    let handle = staged["handle"]
        .as_str()
        .unwrap_or_else(|| panic!("stage failed: {resp}"))
        .to_string();
    assert_eq!(staged["status"], json!("staged"));

    // 2. apply before approval: refused, and nothing written
    let (_, resp) = rpc(
        &client,
        call(3, "apply_staged", json!({"handle": handle})),
        Some(&secret),
    )
    .await;
    assert_eq!(payload(&resp)["error"], json!("not_approved"));
    let (portfolios,): (i64,) = sqlx::query_as("SELECT count(*) FROM portfolios")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(portfolios, 0);

    // 3. a human approves, over the session-authenticated route
    let approve_path = format!("/api/staged-batches/{handle}/approve");
    let approval = client.post(&approve_path).dispatch().await;
    let approval_status = approval.status();
    let body = approval.into_string().await.unwrap_or_default();
    assert_eq!(approval_status, Status::Ok, "approve body: {body}");

    // 4. now the agent may write
    let (_, resp) = rpc(
        &client,
        call(4, "apply_staged", json!({"handle": handle})),
        Some(&secret),
    )
    .await;
    let applied = payload(&resp);
    assert_eq!(applied["status"], json!("applied"), "apply failed: {resp}");
    assert_eq!(applied["transaction_count"], json!(1));

    let (portfolios, assets, transactions): (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM portfolios),
                (SELECT count(*) FROM assets),
                (SELECT count(*) FROM transactions)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((portfolios, assets, transactions), (1, 1, 1));

    // 5. and the agent can read back what it wrote, through the read scope
    let (_, resp) = rpc(
        &client,
        call(5, "list_portfolios", json!({})),
        Some(&secret),
    )
    .await;
    let portfolios_out = payload(&resp);
    assert_eq!(portfolios_out.as_array().unwrap().len(), 1);
    assert_eq!(portfolios_out[0]["transaction_count"], json!(1));
}

#[tokio::test]
async fn an_agent_sees_only_its_own_users_portfolios() {
    let (pool, alice, alice_client) = client("mcp_iso").await;
    let alice_secret = token(&pool, alice, &["read"]).await;
    rpc(&alice_client, initialize(1), Some(&alice_secret)).await;

    let (_, resp) = rpc(&alice_client, call(2, "list_portfolios", json!({})), Some(&alice_secret)).await;
    assert_eq!(payload(&resp).as_array().unwrap().len(), 0);

    // Bob's portfolio, in the same database, is not a thing Alice can name.
    let bob = common::seed_user(&pool, "bob").await;
    let (bob_portfolio,): (i64,) = sqlx::query_as(
        "INSERT INTO portfolios (name, currency, base_currency, owner_id)
         VALUES ('Bobs', 'EUR', 'EUR', $1) RETURNING id",
    )
    .bind(bob)
    .fetch_one(&pool)
    .await
    .unwrap();

    let (_, resp) = rpc(&alice_client, call(3, "list_portfolios", json!({})), Some(&alice_secret)).await;
    assert_eq!(payload(&resp).as_array().unwrap().len(), 0, "the list is scoped to the caller");

    let (_, resp) = rpc(
        &alice_client,
        call(4, "get_portfolio", json!({"portfolio_id": bob_portfolio})),
        Some(&alice_secret),
    )
    .await;
    assert_eq!(
        payload(&resp)["error"],
        json!("portfolio_not_found"),
        "a stranger's portfolio is answered like one that does not exist"
    );
}

#[tokio::test]
async fn get_staged_reports_what_a_human_actually_approved() {
    let (pool, user, client) = client("mcp_get_staged").await;
    let secret = token(&pool, user, &["import"]).await;
    rpc(&client, initialize(1), Some(&secret)).await;

    let proposal: backend_rust::agent::protocol::Proposal = serde_json::from_value(json!({
            "target": {"kind": "new", "name": "D", "base_currency": "EUR"},
            "assets": [{"symbol": "A", "asset_type": "ETF", "transactions": [
        {"type": "BUY", "date": "2024-01-01", "quantity": "1", "price": "1", "fee": "0"}]}]
    }))
    .unwrap();
    let handle = staging::stage(&pool, user, &proposal, 60).await.unwrap().handle;

    let (_, resp) = rpc(&client, call(2, "get_staged", json!({"handle": handle})), Some(&secret)).await;
    let body = payload(&resp);
    assert_eq!(body["status"], json!("staged"));
    assert_eq!(body["expired"], json!(false));
    assert!(body["preview"]["assets"].is_array(), "the preview comes back intact");
}

// --- the read tools ----------------------------------------------------------------

/// A portfolio with two buys and one sell, inserted directly; the staging path has its own
/// test and this section is about reading, not writing.
async fn seed_rows(pool: &sqlx::PgPool, user: i64) -> (i64, i64) {
    let (portfolio,): (i64,) = sqlx::query_as(
        "INSERT INTO portfolios (name, currency, base_currency, owner_id)
         VALUES ('Seed', 'EUR', 'EUR', $1) RETURNING id",
    )
    .bind(user)
    .fetch_one(pool)
    .await
    .unwrap();
    let (asset,): (i64,) = sqlx::query_as(
        "INSERT INTO assets (portfolio_id, symbol, name, asset_type, currency)
         VALUES ($1, 'IWDA', 'iShares Core MSCI World', 'ETF', 'EUR') RETURNING id",
    )
    .bind(portfolio)
    .fetch_one(pool)
    .await
    .unwrap();
    for (date, kind, qty, price) in [
        ("2024-01-05", "BUY", "1.5", "80.00"),
        ("2024-02-05", "BUY", "0.5", "90.00"),
        ("2024-03-05", "SELL", "1.0", "95.00"),
    ] {
        sqlx::query(
            "INSERT INTO transactions (asset_id, date, type, quantity, price, fee, provenance_portfolio_id)
             VALUES ($1, $2::timestamptz, $3, $4, $5, '0',
                     (SELECT portfolio_id FROM assets WHERE id = $1))",
        )
        .bind(asset)
        .bind(date)
        .bind(kind)
        .bind(qty)
        .bind(price)
        .execute(pool)
        .await
        .unwrap();
    }
    (portfolio, asset)
}

#[tokio::test]
async fn list_transactions_returns_money_as_strings_and_reports_the_total() {
    let (pool, user, client) = client("mcp_list_tx").await;
    let secret = token(&pool, user, &["read"]).await;
    rpc(&client, initialize(1), Some(&secret)).await;
    let (portfolio, _) = seed_rows(&pool, user).await;

    let (_, resp) = rpc(
        &client,
        call(2, "list_transactions", json!({"portfolio_id": portfolio})),
        Some(&secret),
    )
    .await;
    let body = payload(&resp);
    assert_eq!(body["total"], json!(3));
    let rows = body["transactions"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    // Newest first, so the most recent activity is what survives a truncating client.
    assert_eq!(rows[0]["date"], json!("2024-03-05"));
    // The project rule: money crosses a wire as a string, never a JSON number. A float
    // here would be a silent rounding of a tax lot.
    assert!(
        rows[0]["price"].is_string(),
        "price must be a string, got {}",
        rows[0]["price"]
    );
    assert_eq!(rows[0]["price"], json!("95.00"));
}

#[tokio::test]
async fn list_transactions_paginates_and_filters() {
    let (pool, user, client) = client("mcp_page").await;
    let secret = token(&pool, user, &["read"]).await;
    rpc(&client, initialize(1), Some(&secret)).await;
    let (portfolio, _) = seed_rows(&pool, user).await;

    let (_, resp) = rpc(
        &client,
        call(2, "list_transactions", json!({"portfolio_id": portfolio, "limit": 2})),
        Some(&secret),
    )
    .await;
    let body = payload(&resp);
    assert_eq!(body["total"], json!(3), "total counts the whole set, not the page");
    assert_eq!(body["transactions"].as_array().unwrap().len(), 2);

    // A date range that excludes the sell.
    let (_, resp) = rpc(
        &client,
        call(3, "list_transactions",
             json!({"portfolio_id": portfolio, "to": "2024-02-01", "type": "buy"})),
        Some(&secret),
    )
    .await;
    let body = payload(&resp);
    assert_eq!(body["total"], json!(1));
    assert_eq!(body["transactions"][0]["date"], json!("2024-01-05"));

    // A loose date is refused rather than quietly reflowed.
    let (_, resp) = rpc(
        &client,
        call(4, "list_transactions", json!({"portfolio_id": portfolio, "from": "2024-3-1"})),
        Some(&secret),
    )
    .await;
    assert_eq!(payload(&resp)["error"], json!("bad_date"));
}

#[tokio::test]
async fn get_performance_does_not_publish_the_constants_it_cannot_measure() {
    let (pool, user, client) = client("mcp_perf").await;
    let secret = token(&pool, user, &["read"]).await;
    rpc(&client, initialize(1), Some(&secret)).await;
    let (portfolio, _) = seed_rows(&pool, user).await;

    let (_, listed) = rpc(
        &client,
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}),
        Some(&secret),
    )
    .await;
    let tools = listed["result"]["tools"].as_array().unwrap();
    let perf = tools.iter().find(|t| t["name"] == "get_performance").unwrap();
    let description = perf["description"].as_str().unwrap();
    // The description carries the whole burden, so it has to name the three constants.
    for named in ["volatility", "sharpe_ratio", "beta"] {
        assert!(
            description.contains(named),
            "the description must warn about {named}: {description}"
        );
    }

    let (_, resp) = rpc(
        &client,
        call(3, "get_performance", json!({"portfolio_id": portfolio})),
        Some(&secret),
    )
    .await;
    let body = payload(&resp);
    // Absent, not zero. A field that is present gets quoted; a description telling a model
    // to ignore a number it can see loses to the number.
    let metrics = body["metrics"]
        .as_object()
        .unwrap_or_else(|| panic!("no metrics in {body}"));
    assert!(!metrics.contains_key("realized_pnl"), "realized_pnl must be stripped: {metrics:?}");
    assert!(!metrics.contains_key("unrealized_pnl"), "unrealized_pnl must be stripped: {metrics:?}");
}

#[tokio::test]
async fn get_transaction_pnl_refuses_a_buy_and_says_why() {
    let (pool, user, client) = client("mcp_pnl").await;
    let secret = token(&pool, user, &["read"]).await;
    rpc(&client, initialize(1), Some(&secret)).await;
    let (portfolio, _) = seed_rows(&pool, user).await;

    let (buy_id, sell_id): (i64, i64) = sqlx::query_as(
        "SELECT min(id), max(id) FROM transactions WHERE asset_id = (SELECT id FROM assets WHERE portfolio_id = $1)",
    )
    .bind(portfolio)
    .fetch_one(&pool)
    .await
    .unwrap();

    let (_, resp) = rpc(
        &client,
        call(2, "get_transaction_pnl", json!({"transaction_id": buy_id})),
        Some(&secret),
    )
    .await;
    assert_eq!(payload(&resp)["error"], json!("not_a_sell"));

    // The sell does reach the engine. Whether it matches a lot depends on pricing, which
    // is not available here, so either a breakdown or a refusal is a correct answer — what
    // must not happen is a protocol error.
    let (status, resp) = rpc(
        &client,
        call(3, "get_transaction_pnl", json!({"transaction_id": sell_id})),
        Some(&secret),
    )
    .await;
    assert_eq!(status, Status::Ok, "body: {resp}");
    assert!(
        resp["result"].is_object(),
        "a sell must produce a result, not a protocol error: {resp}"
    );
}

#[tokio::test]
async fn read_tools_answer_not_found_for_someone_elses_rows() {
    let (pool, alice, client) = client("mcp_read_iso").await;
    let secret = token(&pool, alice, &["read"]).await;
    rpc(&client, initialize(1), Some(&secret)).await;

    let bob = common::seed_user(&pool, "bob").await;
    let (bob_portfolio, bob_asset) = seed_rows(&pool, bob).await;
    let (bob_tx,): (i64,) = sqlx::query_as(
        "SELECT id FROM transactions WHERE asset_id = $1 LIMIT 1",
    )
    .bind(bob_asset)
    .fetch_one(&pool)
    .await
    .unwrap();

    for (tool, args) in [
        ("get_performance", json!({"portfolio_id": bob_portfolio})),
        ("get_tax_summary", json!({"portfolio_id": bob_portfolio})),
        ("get_transaction_pnl", json!({"transaction_id": bob_tx})),
    ] {
        let (_, resp) = rpc(&client, call(2, tool, args), Some(&secret)).await;
        let code = payload(&resp)["error"].clone();
        // The exact code, not "some string". `matches!(code, Value::String(_))` passed for
        // any refusal at all, so deleting `require_transaction` from `get_transaction_pnl`
        // — which would make the tool answer `pricing` or `database` about a stranger's id
        // — left this test green. The code IS the claim.
        let expected = match tool {
            "get_transaction_pnl" => "transaction_not_found",
            _ => "portfolio_not_found",
        };
        assert_eq!(
            code, json!(expected),
            "{tool} must answer {expected} for a stranger's id, got {resp}"
        );
    }

    // And the list is empty rather than leaky.
    let (_, resp) = rpc(&client, call(3, "list_transactions", json!({})), Some(&secret)).await;
    assert_eq!(payload(&resp)["total"], json!(0));
}

#[tokio::test]
async fn lookup_asset_refuses_a_malformed_isin_without_reaching_the_network() {
    let (pool, user, client) = client("mcp_lookup").await;
    let secret = token(&pool, user, &["read"]).await;
    rpc(&client, initialize(1), Some(&secret)).await;

    for bad in ["", "XS012345678", "123456789012", "TOOLONGISIN"] {
        let (_, resp) = rpc(&client, call(2, "lookup_asset", json!({"isin": bad})), Some(&secret)).await;
        assert_eq!(payload(&resp)["error"], json!("bad_isin"), "{bad:?} should be refused");
    }
}

#[tokio::test]
async fn lookup_asset_answers_an_ambiguous_isin_with_its_candidates() {
    // O8 on the agent's surface. The route answers `200` with the candidates; the tool has to
    // answer the same thing as a *successful* call. `refused("not_found")` here would tell an
    // agent the ISIN does not exist, and an agent that cannot see the choice will pick a
    // symbol by itself — which is the guess `lookup_asset` exists to avoid.
    let (pool, user) = db_with_user("mcp_lookup_ambiguous").await;
    let client = Client::tracked(build_rocket_with_identity(
        pool.clone(),
        user,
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
        )]),
    ))
    .await
    .expect("valid rocket");
    let secret = token(&pool, user, &["read"]).await;
    rpc(&client, initialize(1), Some(&secret)).await;

    let (_, resp) = rpc(
        &client,
        call(2, "lookup_asset", json!({"isin": "IE00BK5BQT80"})),
        Some(&secret),
    )
    .await;
    assert_eq!(
        resp["result"]["isError"],
        json!(false),
        "several listings is an answer, not a refused call: {resp}"
    );
    let body = payload(&resp);
    assert_eq!(body["symbol"], json!(null), "nothing may be picked for the caller");
    assert_eq!(body["name"], json!(null));
    assert_eq!(body["asset_type"], json!(null));
    let listed: Vec<&str> = body["candidates"]
        .as_array()
        .unwrap_or_else(|| panic!("no candidates in {body}"))
        .iter()
        .map(|c| c["provider_symbol"].as_str().unwrap())
        .collect();
    assert_eq!(listed, vec!["VWCE.DE", "VWCE.F"], "every listing, in the resolver's order");
}

// --- the transport itself -----------------------------------------------------------

#[tokio::test]
async fn a_batch_bigger_than_rockets_default_body_limit_still_reaches_the_tools() {
    // Rocket's default `bytes` limit is 8 KiB (`Limits::BYTES`) and this application
    // deliberately configures no `Limits` at all (`lib.rs`: the bundle upload is capped per
    // route). A `Vec<u8>` body guard on this route therefore read 8 KiB and answered `400`
    // before the handler ran — silently capping `stage_import` at roughly ninety rows while
    // `staging::MAX_TRANSACTIONS_PER_BATCH` promised five hundred, and leaving
    // `config.max_request_body_bytes` as dead configuration. The route opens its own body
    // under `MAX_BODY_BYTES` instead.
    //
    // This is the mutation-proof: put `body: Vec<u8>` back and this test answers 400 with
    // the payload never reaching a tool.
    let (pool, user, client) = client("mcp_big_body").await;
    let (portfolio_id, _) = seed_rows(&pool, user).await;
    let secret = token(&pool, user, &["import"]).await;
    let (status, _) = rpc(&client, initialize(1), Some(&secret)).await;
    assert_eq!(status, Status::Ok);

    // 200 rows of a realistic shape — the size is the point, so it is asserted, not assumed.
    let rows: Vec<Value> = (0..200)
        .map(|i| {
            json!({
                "type": "BUY",
                "date": format!("2024-01-{:02}", (i % 28) + 1),
                "quantity": "10.50",
                "price": "175.99",
                "fee": "4.99"
            })
        })
        .collect();
    let body = call(
        2,
        "stage_import",
        json!({"payload": {
            "target": {"kind": "existing", "portfolio_id": portfolio_id},
            "assets": [{"symbol": "BIGBATCH", "asset_type": "ETF", "transactions": rows}]
        }}),
    );
    let size = body.to_string().len();
    assert!(
        size > 8 * 1024,
        "the payload must clear Rocket's default 8 KiB body limit, got {size} bytes"
    );

    let (status, resp) = rpc(&client, body, Some(&secret)).await;
    assert_eq!(status, Status::Ok, "{size}-byte body refused: {resp}");
    let out = payload(&resp);
    assert_eq!(out["status"], json!("staged"), "{out}");
    assert_eq!(
        out["preview"]["totals"]["transactions"],
        json!(200),
        "every row arrived: {out}"
    );
}

// --- the method mismatch, which read as "not deployed" --------------------------------
//
// `/mcp` is POST-only, and Rocket answers a URI that exists under another method with its
// own HTML 404. An operator opening the URL in a browser therefore sees the same page they
// would see if the deploy had failed — which is exactly what happened in production, on a
// healthy deployment. These pin the 405 that replaced that page, and that the kill switch
// still removes it.

#[tokio::test]
async fn a_get_on_mcp_says_what_the_door_accepts() {
    let (_pool, _user, client) = client("mcp_get_method").await;
    let res = client.get("/mcp").dispatch().await;
    assert_eq!(
        res.status(),
        Status::MethodNotAllowed,
        "a browser's GET must not answer 404, which is what a healthy /mcp used to look like"
    );
    assert_eq!(
        res.headers().get_one("Allow"),
        Some("POST"),
        "RFC 9110 wants Allow on a 405, and it is the one header that makes the reply usable"
    );
    let body: Value = serde_json::from_str(&res.into_string().await.unwrap()).unwrap();
    assert_eq!(body["error"], "method_not_allowed");
    assert!(
        body["detail"]
            .as_str()
            .unwrap_or_default()
            .contains("POST"),
        "the body has to name the method, or the operator is back to guessing: {body}"
    );
}

#[tokio::test]
async fn the_method_mismatch_needs_no_credential() {
    // The request that needs telling is by definition one that has not authenticated. A
    // 401 here would send the operator down the token path for a problem that is the method.
    let (_pool, _user, client) = client("mcp_401_vs_405").await;
    for (method, name) in [
        (rocket::http::Method::Put, "PUT"),
        (rocket::http::Method::Delete, "DELETE"),
        (rocket::http::Method::Patch, "PATCH"),
    ] {
        let res = client
            .req(method, "/mcp")
            .header(ContentType::JSON)
            .body("{}")
            .dispatch()
            .await;
        assert_eq!(
            res.status(),
            Status::MethodNotAllowed,
            "{name} /mcp answered {} instead of 405",
            res.status()
        );
    }
}

#[tokio::test]
async fn the_mismatch_routes_do_not_shadow_the_real_post() {
    // The risk of mounting four more routes on the same path is that one of them wins a POST.
    // The POST must still reach the bearer check, which is the only thing between the tools
    // and the open internet.
    let (_pool, _user, client) = client("mcp_post_still_live").await;
    let (status, _) = rpc(&client, initialize(1), None).await;
    assert_eq!(
        status,
        Status::Unauthorized,
        "POST /mcp must still hit the bearer check, not the method-mismatch routes"
    );
}

#[tokio::test]
async fn an_unmounted_surface_does_not_advertise_a_door() {
    // With `AGENT_MCP_MOUNT` off there is nothing to knock on, so a 405 would be a lie —
    // it would claim a POST-accepting endpoint exists here. 404 is the truth in that state.
    let (pool, _user) = db_with_user("mcp_unmounted_get").await;
    let cfg = backend_rust::agent::AgentConfig {
        mcp_mount: false,
        ..Default::default()
    };
    let client = Client::tracked(build_rocket_with_agent_config(pool.clone(), 1, cfg))
        .await
        .expect("valid rocket");
    assert_eq!(
        client.get("/mcp").dispatch().await.status(),
        Status::NotFound,
        "an unmounted surface must not answer 405"
    );
}

// --- identity on the staged write path ---------------------------------------------

/// The proposal both identity tests below stage: one asset whose ISIN is the only thing
/// there is to resolve from. The symbol is deliberately the label, not the listing — what
/// the resolver answers is the symbol the provider knows.
fn proposal_with_isin() -> Value {
    json!({
        "target": {"kind": "new", "name": "Depot", "base_currency": "EUR"},
        "assets": [{
            "symbol": "IWDA", "isin": "IE00B4L5Y983", "asset_type": "ETF",
            "transactions": [
                {"type": "BUY", "date": "2024-03-01", "quantity": "1.5", "price": "82.34", "fee": "0.00"}
            ]
        }]
    })
}

/// Stage through `/mcp`, approve over the session route, apply through `/mcp`, and answer
/// with the apply result.
///
/// One helper because the three steps are inseparable: an apply before the approval writes
/// nothing, and re-doing the sequence in each test is how one of them ends up approving a
/// different handle than it applies.
async fn stage_approve_and_apply(client: &Client, secret: &str, proposal: Value) -> Value {
    let (_, resp) = rpc(
        client,
        call(2, "stage_import", json!({"payload": proposal})),
        Some(secret),
    )
    .await;
    let handle = payload(&resp)["handle"]
        .as_str()
        .unwrap_or_else(|| panic!("stage failed: {resp}"))
        .to_string();

    let approval = client
        .post(format!("/api/staged-batches/{handle}/approve"))
        .dispatch()
        .await;
    assert_eq!(approval.status(), Status::Ok, "a human approves the handle");

    let (_, resp) = rpc(
        client,
        call(4, "apply_staged", json!({"handle": handle})),
        Some(secret),
    )
    .await;
    payload(&resp)
}

/// The tool resolves, because the resolver the process manages reaches it.
///
/// This is the half that a diff cannot prove: `apply_staged` called `staging::apply`, which
/// carries a no-op resolver, so a staged import recorded no identity at all while the direct
/// `apply_with_resolver` tests passed. Asserting the row exists is the only way to know the
/// wiring is live on the path an agent actually uses.
#[tokio::test]
async fn a_staged_import_through_the_tool_records_the_identity_it_resolved() {
    let (pool, user) = db_with_user("mcp_identity_resolved").await;
    let client = Client::tracked(build_rocket_with_identity(
        pool.clone(),
        user,
        FakeResolver::new(vec![(
            vec!["IE00B4L5Y983"],
            ResolveOutcome::Resolved {
                provider_symbol: "IWDA.AS".into(),
                ticker: Some("IWDA".into()),
                name: None,
                security_type: None,
            },
        )]),
    ))
    .await
    .expect("valid rocket");
    let secret = token(&pool, user, &["read", "import"]).await;
    rpc(&client, initialize(1), Some(&secret)).await;

    let applied = stage_approve_and_apply(&client, &secret, proposal_with_isin()).await;
    assert_eq!(applied["status"], json!("applied"), "apply failed: {applied}");

    let row: (String, String, String) = sqlx::query_as(
        "SELECT provider, provider_symbol, source FROM asset_pricing_identity",
    )
    .fetch_one(&pool)
    .await
    .expect("the staged apply must record the identity it resolved");
    // `isin-unique`: a staged proposal carries no MIC, so no venue selected the listing.
    assert_eq!(row, ("openfigi".into(), "IWDA.AS".into(), "isin-unique".into()));
}

/// §7's import column, on the path the agent uses.
///
/// The default test rocket's resolver answers `ProviderDown` for every ISIN — the honest
/// "no network here" answer — and the import has to land anyway: every row of a broker
/// statement goes through this path, so a provider outage that refused the write would lose
/// the statement. The asset is stored and priced by its label; nothing is recorded as
/// resolved.
#[tokio::test]
async fn a_staged_import_through_the_tool_survives_a_provider_outage() {
    let (pool, user, client) = client("mcp_identity_outage").await;
    let secret = token(&pool, user, &["read", "import"]).await;
    rpc(&client, initialize(1), Some(&secret)).await;

    let applied = stage_approve_and_apply(&client, &secret, proposal_with_isin()).await;
    assert_eq!(applied["status"], json!("applied"), "apply failed: {applied}");

    let (assets, identity): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM assets), (SELECT count(*) FROM asset_pricing_identity)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (assets, identity),
        (1, 0),
        "the asset is stored and priced by its label; nothing was resolved to record"
    );
}

#[tokio::test]
async fn tax_summary_tool_takes_the_same_row_selection_as_the_route() {
    // `kinds` is parsed by the same helper as the route, so the tool must answer the same
    // selection and the same refusals. Before this test the argument was new code with no
    // coverage: deleting it, ignoring it, or accepting it without a window all left the
    // suite green, and the release note's "the MCP tool takes the same parameter" was
    // unpinned.
    let (pool, user, client) = client("mcp_tax_summary_kinds").await;
    let secret = token(&pool, user, &["read"]).await;
    rpc(&client, initialize(1), Some(&secret)).await;
    let (portfolio, _) = seed_rows(&pool, user).await;

    // The default is the realized pair. `seed_rows` leaves 1.0 unit open and seeds no
    // prices, so a tool that asked for the mark -- or ignored `kinds` and answered
    // everything -- would fail here instead of answering rows.
    let (_, resp) = rpc(
        &client,
        call(2, "get_tax_summary", json!({
            "portfolio_id": portfolio, "from": "2024-01-01", "to": "2024-03-31"
        })),
        Some(&secret),
    )
    .await;
    let body = payload(&resp);
    assert_eq!(body["context"]["kinds"], json!(["SOLD_LOT", "UNMATCHED"]), "{body}");
    let kinds: Vec<&str> = body["rows"].as_array().unwrap().iter()
        .map(|r| r["row_type"].as_str().unwrap()).collect();
    assert!(kinds.contains(&"SOLD_LOT"), "{kinds:?}");
    assert!(!kinds.contains(&"OPEN_LOT"), "{kinds:?}");

    // Asking for the open lots asks for a close the fixture does not have, and the tool
    // must refuse with the route's body rather than answer a selection it could not honour.
    let (_, resp) = rpc(
        &client,
        call(3, "get_tax_summary", json!({
            "portfolio_id": portfolio, "from": "2024-01-01", "to": "2024-03-31",
            "kinds": "OPEN_LOT"
        })),
        Some(&secret),
    )
    .await;
    let body = payload(&resp);
    assert_eq!(body["missing_prices"], json!(["IWDA"]), "{body}");

    // `kinds` without a window is refused, not ignored: the undated answer has no rows to
    // select, which is the same rule the route applies.
    let (_, resp) = rpc(
        &client,
        call(4, "get_tax_summary", json!({
            "portfolio_id": portfolio, "kinds": "SOLD_LOT"
        })),
        Some(&secret),
    )
    .await;
    let body = payload(&resp);
    let error = body["error"].as_str().unwrap_or_default();
    assert!(error.contains("kinds"), "the refusal names the parameter: {body}");
    assert!(
        error.contains("from") && error.contains("to"),
        "and says a window is what it needs: {body}"
    );
}
