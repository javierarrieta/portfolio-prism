//! `POST /api/assets/resolve-identity`: what an import preview shows before it writes.
//!
//! The batch's rows are answered per item, in the order they were sent, each echoing the
//! caller's own `client_ref`. A provider failure is an outcome on the rows it touched, never
//! a status for the batch: §7 of the identity spec says an import proceeds when the provider
//! is down, and a preview that refused to render would be a worse answer than one that says
//! "unverified".

use std::sync::Arc;
use std::time::Duration;

use rocket::http::{Header, HeaderMap, Status};
use rocket::response::{self, Responder};
use rocket::serde::json::Json;
use rocket::{Request, State};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::auth::guard::AuthedUser;
use crate::rate_limit::RequestBudget;
use crate::services::identity::{Candidate, IdentityResolver};
use crate::services::identity_preview::{
    BatchError, ItemOutcome, ItemRequest, ProviderStatus, MAX_ITEMS, resolve_batch_budgeted,
};

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ItemRequestDto {
    /// The caller's own row label, echoed back verbatim. Opaque to the server.
    pub client_ref: String,
    #[serde(default)]
    pub isin: String,
    /// ISO 10383 MIC. Empty means the statement did not say.
    #[serde(default)]
    pub exchange: String,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ResolveRequest {
    pub items: Vec<ItemRequestDto>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ResolveResponse {
    pub items: Vec<ItemResultDto>,
    pub provider_status: String,
    pub resolved: usize,
    pub unverified: usize,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct ItemResultDto {
    pub client_ref: String,
    pub kind: String,
    pub provider_symbol: Option<String>,
    pub ticker: Option<String>,
    pub name: Option<String>,
    pub security_type: Option<String>,
    pub rule: Option<String>,
    pub candidates: Vec<CandidateDto>,
    pub retry_after_seconds: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct CandidateDto {
    pub provider_symbol: String,
    pub exch_code: String,
    /// The ISO 10383 MIC for `exch_code`, or `null` when the provider's code names zero or
    /// more than one venue. The create path sends `mic`, never `exch_code`.
    pub mic: Option<String>,
    pub name: String,
}

/// One service outcome in the route's shape. A single mapping, so the wire body and the
/// staging pre-pass cannot spell the same outcome two ways.
fn dto(client_ref: &str, outcome: ItemOutcome) -> ItemResultDto {
    let (kind, provider_symbol, ticker, name, security_type, rule, candidates, retry) =
        match outcome {
            ItemOutcome::Resolved {
                provider_symbol,
                ticker,
                name,
                security_type,
                rule,
            } => (
                "resolved",
                Some(provider_symbol),
                ticker,
                name,
                security_type,
                Some(rule.to_string()),
                Vec::new(),
                None,
            ),
            ItemOutcome::Ambiguous { candidates } => (
                "ambiguous",
                None,
                None,
                None,
                None,
                None,
                candidates
                    .into_iter()
                    .map(
                        |Candidate {
                             provider_symbol,
                             exch_code,
                             mic,
                             name,
                         }| CandidateDto {
                            provider_symbol,
                            exch_code,
                            mic,
                            name,
                        },
                    )
                    .collect(),
                None,
            ),
            ItemOutcome::NoUniversalId => (
                "no_universal_id",
                None,
                None,
                None,
                None,
                None,
                Vec::new(),
                None,
            ),
            ItemOutcome::UnknownSymbol => (
                "unknown_symbol",
                None,
                None,
                None,
                None,
                None,
                Vec::new(),
                None,
            ),
            ItemOutcome::ProviderDown => (
                "provider_down",
                None,
                None,
                None,
                None,
                None,
                Vec::new(),
                None,
            ),
            ItemOutcome::RateLimited { retry_after } => (
                "rate_limited",
                None,
                None,
                None,
                None,
                None,
                Vec::new(),
                retry_after.map(|d: Duration| d.as_secs()),
            ),
        };
    ItemResultDto {
        client_ref: client_ref.to_string(),
        kind: kind.to_string(),
        provider_symbol,
        ticker,
        name,
        security_type,
        rule,
        candidates,
        retry_after_seconds: retry,
    }
}

/// Every failure this route can produce: a status, an optional `Retry-After`, and a
/// `{"error": ...}` body. A struct rather than a tuple because Rocket 0.5.1 implements
/// `Responder` for `(Status, R)` only, so a `(Status, Header, Json)` is not a response —
/// `backup.rs` documents the same rule for its `BackupError`.
pub struct ResolveError {
    status: Status,
    headers: HeaderMap<'static>,
    body: Json<serde_json::Value>,
}

impl<'r> Responder<'r, 'static> for ResolveError {
    fn respond_to(self, req: &'r Request<'_>) -> response::Result<'static> {
        let mut response = self.body.respond_to(req)?;
        response.set_status(self.status);
        for header in self.headers.into_iter() {
            response.adjoin_header(header);
        }
        Ok(response)
    }
}

/// A failure with no extra headers.
fn fail(status: Status, body: serde_json::Value) -> ResolveError {
    ResolveError {
        status,
        headers: HeaderMap::new(),
        body: Json(body),
    }
}

/// A spent budget is a `429` the client may retry, and `Retry-After` says when rather
/// than leaving the UI to guess whether the provider was at fault.
fn rate_limited(wait: Duration, charge: u32) -> ResolveError {
    let secs = wait.as_secs().max(1);
    let mut headers = HeaderMap::new();
    headers.add(Header::new("Retry-After", secs.to_string()));
    ResolveError {
        status: Status::TooManyRequests,
        headers,
        body: Json(serde_json::json!({
            "error": "rate_limited",
            "detail": format!("this preview costs {charge} provider requests; retry in {secs}s")
        })),
    }
}

#[utoipa::path(
    post,
    path = "/api/assets/resolve-identity",
    request_body = ResolveRequest,
    responses(
        (status = 200, description = "One outcome per row, in the order sent. A provider failure is per item: `provider_status` says whether any row is unverified and why", body = ResolveResponse),
        (status = 400, description = "A row's `exchange` is not a MIC; the body names the row"),
        (status = 422, description = "More than 100 items; the body names the cap"),
        (status = 429, description = "The caller's preview budget is spent; `Retry-After` says for how long"),
        (status = 500, description = "The identity table could not be read")
    )
)]
// No access-gate marker here, and it cannot have one: the marker's cross-check fails closed
// on any `<...>` in the route attribute, and `data = "<req>"` is one. This handler clears
// Rule A the way `GET /api/assets/lookup` does — the file is in the gate's EXEMPT list,
// because it resolves no caller-supplied id — and Rule C by taking `AuthedUser`. It genuinely
// resolves no portfolio, asset or transaction row by id: the batch names ISIN+MIC pairs, and
// everything it answers is public market data or a resolution the table already holds.
#[post("/assets/resolve-identity", data = "<req>")]
pub async fn resolve_identity(
    user: AuthedUser,
    req: Json<ResolveRequest>,
    pool: &State<crate::db::DbPool>,
    resolver: &State<Arc<dyn IdentityResolver>>,
    budget: &State<Arc<RequestBudget>>,
) -> Result<Json<ResolveResponse>, ResolveError> {
    let items: Vec<ItemRequest> = req
        .items
        .iter()
        .map(|i| ItemRequest {
            client_ref: i.client_ref.clone(),
            isin: i.isin.clone(),
            exchange: i.exchange.clone(),
        })
        .collect();

    // The cap is answered before anything is charged: an over-cap file of 101 rows that all
    // carry an ISIN must be a 422 naming the cap, not a 429 from a burst that cannot pay the
    // 11-request charge. `resolve_batch` keeps its own check as the backstop for Task 6's
    // direct service call.
    if items.len() > MAX_ITEMS {
        return Err(fail(
            Status::UnprocessableEntity,
            serde_json::json!({"error": "too_many_items", "given": items.len(), "max": MAX_ITEMS}),
        ));
    }

    // The charge is taken inside `resolve_batch_budgeted`, after the venues are validated
    // and the distinct pairs are collected — so a `400` for a junk MIC, a row with no
    // usable ISIN, and a pair the table can answer all cost nothing. `provider_requests`
    // over the row count used to spend a user's whole minute for one provider request.
    match resolve_batch_budgeted(
        pool.inner(),
        resolver.inner().as_ref(),
        &items,
        Some((budget.inner(), user.id)),
    )
    .await
    {
        Ok(batch) => Ok(Json(ResolveResponse {
            items: batch
                .items
                .iter()
                .map(|r| dto(&r.client_ref, r.outcome.clone()))
                .collect(),
            provider_status: match batch.provider_status {
                ProviderStatus::Ok => "ok".into(),
                ProviderStatus::RateLimited => "rate_limited".into(),
                ProviderStatus::Down => "down".into(),
            },
            resolved: batch.resolved,
            unverified: batch.unverified,
        })),
        Err(BatchError::TooManyItems { given, max }) => Err(fail(
            Status::UnprocessableEntity,
            serde_json::json!({"error": "too_many_items", "given": given, "max": max}),
        )),
        Err(BatchError::InvalidExchange { client_ref }) => Err(fail(
            Status::BadRequest,
            serde_json::json!({
                "error": "invalid_exchange",
                "client_ref": client_ref,
                "detail": "exchange must be a venue this deployment can resolve, or empty"
            }),
        )),
        Err(BatchError::Database) => Err(fail(
            Status::InternalServerError,
            serde_json::json!({
                "error": "database",
                "detail": "the identity table could not be read"
            }),
        )),
        Err(BatchError::Budget { wait, charge }) => Err(rate_limited(wait, charge)),
    }
}
