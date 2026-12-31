use crate::api_routes::lookup::{AssetLookupResult, LookupCandidate};
use crate::models;
use crate::schemas;
use utoipa::OpenApi;
use utoipa::openapi::Required;
use utoipa::openapi::path::PathItemType;
use utoipa::openapi::security::{ApiKey, ApiKeyValue, SecurityRequirement, SecurityScheme};
use utoipa::openapi::{Components, RefOr, Response};

#[derive(OpenApi)]
#[openapi(
    paths(
        crate::api_routes::portfolios::create_portfolio,
        crate::api_routes::portfolios::list_portfolios,
        crate::api_routes::portfolios::get_portfolio,
        crate::api_routes::portfolios::delete_portfolio,
        crate::api_routes::portfolios::update_portfolio,
        crate::api_routes::portfolios::move_asset,
        crate::api_routes::transactions::create_asset,
        crate::api_routes::transactions::update_asset,
        crate::api_routes::transactions::delete_asset,
        crate::api_routes::transactions::create_transaction,
        crate::api_routes::transactions::list_portfolio_transactions,
        crate::api_routes::transactions::delete_transaction,
        crate::api_routes::analytics::get_portfolio_tax_summary,
        crate::api_routes::analytics::sync_portfolio_splits,
        crate::api_routes::analytics::get_portfolio_performance,
        crate::api_routes::analytics::get_transaction_sell_pnl,
        crate::api_routes::lookup::lookup_isin,
        crate::api_routes::resolve_identity::resolve_identity,
        crate::api_routes::backup::capabilities,
        crate::api_routes::backup::export,
        crate::api_routes::backup::preview,
        crate::api_routes::backup::restore,
        crate::api_routes::backup::owned,
        crate::api_routes::staged_batches::list_batches,
        crate::api_routes::staged_batches::get_batch,
        crate::api_routes::staged_batches::approve_batch,
        crate::api_routes::tokens::create_token,
        crate::api_routes::tokens::list_tokens,
        crate::api_routes::tokens::revoke_token,
        crate::api_routes::tokens::revoke_all_tokens,
    ),
    components(schemas(
        models::Portfolio,
        models::Asset,
        models::Transaction,
        schemas::PortfolioCreate,
        schemas::PortfolioOut,
        schemas::SyncSplitsOut,
        schemas::SyncSplitFailure,
        schemas::PortfolioUpdate,
        schemas::AssetCreate,
        schemas::AssetUpdate,
        schemas::MoveAssetRequest,
        schemas::MoveAssetResponse,
        schemas::CollisionSurvivor,
        schemas::AssetDeleteConfirm,
        schemas::ApiError,
        schemas::AssetOut,
        // The write side of the transaction type. Referenced by `TransactionCreate`, so
        // without this the document carries a `$ref` to a schema that does not exist —
        // the same shape of mistake the token schemas made, and the reason the enum is
        // registered next to the DTO that points at it rather than in a block elsewhere.
        models::TxType,
        schemas::TransactionCreate,
        schemas::TransactionOut,
        schemas::TaxLot,
        schemas::AssetTaxSummary,
        schemas::LotMatch,
        schemas::SellPnlResponse,
        schemas::ReportContext,
        schemas::AssetTotals,
        schemas::ReportTotals,
        schemas::ReportRow,
        schemas::RowKind,
        schemas::PriceSource,
        schemas::ReportResponse,
        schemas::ErrorBody,
        schemas::MissingRate,
        AssetLookupResult,
        // `AssetLookupResult.candidates` is a `$ref` to this, so without the registration the
        // document points at a schema that does not exist — the failure `tests/openapi_test.rs`
        // was written for, caught by it on the first run.
        LookupCandidate,
        crate::api_routes::resolve_identity::ResolveRequest,
        crate::api_routes::resolve_identity::ItemRequestDto,
        crate::api_routes::resolve_identity::ResolveResponse,
        crate::api_routes::resolve_identity::ItemResultDto,
        crate::api_routes::resolve_identity::CandidateDto,
        // Only the list route's row needs a schema. The detail route answers the stored
        // preview, whose shape is the agent's choosing, and `serde_json::Value` resolves to
        // a free-form object on its own — naming it would imply a shape that does not exist.
        crate::api_routes::staged_batches::BatchOut,
        // Registered as a set: `list_tokens` answers `[TokenOut]`, `create_token`
        // answers `TokenMinted`, and both take `TokenCreate`. Mounting the routes
        // without these leaves the document with `$ref`s to schemas that do not
        // exist, which is what it did until this line.
        crate::api_routes::tokens::TokenCreate,
        crate::api_routes::tokens::TokenMinted,
        crate::api_routes::tokens::TokenOut,
        crate::api_routes::tokens::RevokedCount,
    ))
)]
pub struct ApiDoc;

/// Name of the security scheme the whole API is protected by.
pub const SESSION_SECURITY_SCHEME: &str = "pp_session";

/// The one document this project publishes.
///
/// Every consumer — the `/api-docs` handler, `--print-openapi`, the committed
/// `docs/openapi/openapi.json`, and the route-coverage test — goes through this
/// function, so the served document and the committed one cannot disagree.
///
/// The security scheme and the `401` responses are added here rather than as
/// derive attributes on 15 handlers: one code path, so a handler cannot be
/// forgotten. `bearerAuth` is deliberately **not** declared — that scheme belongs
/// to the API-keys spec, and declaring a scheme nothing accepts is worse than
/// declaring nothing.
pub fn document() -> utoipa::openapi::OpenApi {
    let mut doc = ApiDoc::openapi();

    let components = doc.components.get_or_insert_with(Components::new);
    components.add_security_scheme(
        SESSION_SECURITY_SCHEME,
        SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::with_description(
            SESSION_SECURITY_SCHEME,
            "Session cookie issued by /auth/callback. There is no bearer token in this API: the browser never sees a credential.",
        ))),
    );
    doc.security = Some(vec![SecurityRequirement::new(
        SESSION_SECURITY_SCHEME,
        std::iter::empty::<&str>(),
    )]);

    for (path, item) in doc.paths.paths.iter_mut() {
        // Only the protected surface. `/` and `/api-docs/openapi.json` stay public
        // and must not advertise a `401`.
        // The same rule the fairing enforces, not a bare `/api` prefix: `/api-docs`
        // is a public route and must not be documented as requiring a session.
        if !(path == "/api" || path.starts_with("/api/")) {
            continue;
        }
        for operation in item.operations.values_mut() {
            operation.responses.responses.insert(
                "401".to_string(),
                RefOr::T(Response::new("Not authenticated")),
            );
        }
    }

    mark_required_query_params(&mut doc);

    doc
}

/// The query parameters a route answers `422` without, published as `required`.
///
/// utoipa infers a parameter's `required` from the handler's argument type, and
/// `api_routes::backup` takes `Option<Vec<String>>` for every query parameter it
/// reads, on purpose: a parameter repeated in the URL finalises to `None` on an
/// `Option` field, and reading the field as a sequence is the only way `only_once`
/// can see the duplicate and refuse it. The inference therefore calls all of them
/// optional, and `#[utoipa::path]` 4.x has no attribute to overrule it — `required`
/// is not an accepted inline-parameter attribute, and the inferred schema replaces
/// the declared one whatever is written there. Corrected here instead, in the one
/// function every published document is built from, beside the `401` responses
/// added the same way.
///
/// Only the parameters whose absence is a `422` are listed. `include_prices` and
/// `apply_prices` stay as the derive has them: absent genuinely means off for those
/// two (`parse_query_flag`), and calling them required would publish a contract the
/// panel itself breaks on every plain restore.
///
/// The list is checked rather than trusted: a route or parameter renamed away from it
/// fails the build instead of quietly publishing a required parameter as optional —
/// the exact defect this function exists to remove.
fn mark_required_query_params(doc: &mut utoipa::openapi::OpenApi) {
    const REQUIRED: [(&str, PathItemType, &str); 3] = [
        ("/api/backup/export", PathItemType::Get, "portfolio_ids"),
        ("/api/backup/preview", PathItemType::Post, "mode"),
        ("/api/backup/restore", PathItemType::Post, "mode"),
    ];

    let mut marked = 0;
    for (path, item) in doc.paths.paths.iter_mut() {
        for (kind, operation) in item.operations.iter_mut() {
            for parameter in operation.parameters.iter_mut().flatten() {
                let named = REQUIRED.iter().any(|(p, k, n)| {
                    *p == path.as_str() && k == kind && *n == parameter.name.as_str()
                });
                if named {
                    parameter.required = Required::True;
                    marked += 1;
                }
            }
        }
    }

    assert_eq!(
        marked,
        REQUIRED.len(),
        "mark_required_query_params named {} parameter(s) and found {marked}; a backup route \
         or query parameter was renamed and the published document now calls a required \
         parameter optional",
        REQUIRED.len()
    );
}

/// Serialise [`document`] the one way the committed file is produced. Both the
/// handler and `--print-openapi` use this, because the committed file is compared
/// byte-for-byte in CI and key order differs between serialisers.
pub fn document_json() -> String {
    // Infallible in practice: the document is built from serialisable values.
    serde_json::to_string_pretty(&document()).expect("openapi document serialises")
}
