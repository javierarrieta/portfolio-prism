//! The provider's "no such symbol" answer, end to end through the URL builder and the
//! response parser.
//!
//! The defect this pins is a live one: a Degiro import stored the Xetra ticker `GTQ1`,
//! Yahoo answered it with `404 / "No data found, symbol may be delisted"`, and every
//! non-success had been mapped to `ProviderUnavailable`. A permanent condition — a
//! ticker that is not a Yahoo ticker — was therefore reported as a transient outage:
//! `pricing provider unavailable: status 404 Not Found`, `retryable: true`, and no
//! symbol named. Retrying could not help, and the message pointed at Yahoo rather than
//! at the row the user can fix.
//!
//! Hermetic: `MockYahoo` answers every unregistered symbol with Yahoo's own 404
//! envelope, which is the response production sees.
//!
//! The lookup is keyed by the asset, so each half seeds one: an asset whose symbol the
//! provider has never heard of, and no stored close for it. The 404 then has to come back as
//! `NoData` from the provider, which is the answer under test.

mod common;

use common::{db_with_user, offline_pricing_service, seed_asset, seed_portfolio};
use backend_rust::services::currency_service::PricingError;

#[tokio::test]
async fn a_provider_404_is_no_data_rather_than_an_outage() {
    let (pool, user) = db_with_user("a_provider_404_is_no_data_rather_than_an_outage").await;
    let portfolio_id = seed_portfolio(&pool, user, "not found", "USD").await;
    let asset_id = seed_asset(&pool, portfolio_id, "GTQ1", "GTQ1").await;
    let svc = offline_pricing_service();
    let to = chrono::Utc::now().date_naive();

    assert_eq!(
        svc.get_price(asset_id, "GTQ1", None, &pool).await.unwrap_err(),
        PricingError::NoData,
        "an unknown symbol is a data answer, not a retryable outage"
    );
    assert_eq!(
        svc.get_historical_prices(asset_id, "GTQ1", to - chrono::Duration::days(30), to, &pool)
            .await
            .unwrap_err(),
        PricingError::NoData,
    );
}
