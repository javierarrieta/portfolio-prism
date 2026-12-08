-- 0007: record asset identity without touching how prices are stored.
--
-- Additive on purpose. `historical_prices` keeps its (symbol, date) key in this slice; the
-- split into asset_prices/fx_rates is a separate specification with its own rollback.

ALTER TABLE assets ADD COLUMN exchange TEXT NULL
    CHECK (exchange IS NULL OR exchange = upper(exchange));

CREATE INDEX assets_portfolio_isin ON assets (portfolio_id, isin);

CREATE TABLE asset_pricing_identity (
    asset_id        BIGINT NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    provider        TEXT   NOT NULL CHECK (provider IN ('yahoo', 'openfigi')),
    provider_symbol TEXT   NOT NULL,
    source          TEXT   NOT NULL
                    CHECK (source IN ('isin+venue', 'isin-unique', 'human')),
    currency        TEXT,
    resolved_at     DATE   NOT NULL DEFAULT (now()::date),
    PRIMARY KEY (asset_id, provider)
);
