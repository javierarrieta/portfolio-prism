-- 0008: the price tables, and a best-effort backfill. The old table STAYS.
-- 0009 drops it, in the same startup. Two files rather than one so each commit of the
-- code change can stay green: `sqlx::migrate!` runs every migration at boot, so a single
-- file that also dropped the table would force the schema change and every call site into
-- one commit.

-- Asset closes, owned by the asset. Deleting the asset deletes its history: a close for an
-- asset that no longer exists is not a record of anything, and the alternative (NO ACTION)
-- would make an asset delete fail until the cache was cleared by hand.
CREATE TABLE asset_prices (
    asset_id    BIGINT NOT NULL REFERENCES assets(id) ON DELETE CASCADE,
    date        DATE   NOT NULL,
    close_price TEXT   NOT NULL,
    PRIMARY KEY (asset_id, date)
);

-- Pair rates: market data with no asset and no owner. The provider's pair spelling
-- ('EURUSD=X') never appears here; the pair is spelled in currency codes.
CREATE TABLE fx_rates (
    currency_from TEXT NOT NULL,
    currency_to   TEXT NOT NULL,
    date          DATE NOT NULL,
    close_price   TEXT NOT NULL,
    PRIMARY KEY (currency_from, currency_to, date)
);

-- FX first: it is the half that needs no asset, so a failure here cannot be confused
-- with a symbol that matched nothing.
INSERT INTO fx_rates (currency_from, currency_to, date, close_price)
SELECT upper(substr(symbol, 1, 3)), upper(substr(symbol, 4, 3)), date, close_price
FROM historical_prices
WHERE upper(symbol) ~ '^[A-Z]{6}=X$'
ON CONFLICT DO NOTHING;

-- Asset closes. An asset accepts two spellings: its label, and its resolved provider
-- symbol when it has one. The provider spelling wins where both exist (spec D3); where
-- they DISAGREE the migration raises, because a silent choice here is a wrong number on
-- a tax document.
DO $$
DECLARE
    conflict record;
    stranded bigint;
BEGIN
    FOR conflict IN
        SELECT a.id, a.symbol, i.provider_symbol, lp.date, lp.close_price AS label_close,
               pp.close_price AS provider_close
        FROM assets a
        JOIN asset_pricing_identity i ON i.asset_id = a.id
        JOIN historical_prices lp
          ON upper(lp.symbol) = upper(a.symbol)
        JOIN historical_prices pp
          ON upper(pp.symbol) = upper(i.provider_symbol) AND pp.date = lp.date
        WHERE lp.close_price <> pp.close_price
        ORDER BY a.id, lp.date
    LOOP
        RAISE EXCEPTION 'asset % (%): label close % and provider close % disagree on %',
            conflict.id, conflict.symbol, conflict.label_close, conflict.provider_close,
            conflict.date;
    END LOOP;

    -- Provider spelling where there is one, the label otherwise. `DISTINCT ON` picks one
    -- row per (asset, date) deterministically: the provider spelling sorts first.
    INSERT INTO asset_prices (asset_id, date, close_price)
    SELECT DISTINCT ON (a.id, hp.date) a.id, hp.date, hp.close_price
    FROM assets a
    LEFT JOIN asset_pricing_identity i ON i.asset_id = a.id
    JOIN historical_prices hp
      ON upper(hp.symbol) = upper(COALESCE(i.provider_symbol, a.symbol))
      OR (i.provider_symbol IS NULL AND upper(hp.symbol) = upper(a.symbol))
    ORDER BY a.id, hp.date, (upper(hp.symbol) = upper(COALESCE(i.provider_symbol, ''))) DESC
    ON CONFLICT DO NOTHING;

    -- Guard: an FX-shaped row that produced no fx_rates row.
    SELECT count(*) INTO stranded
    FROM historical_prices hp
    WHERE upper(hp.symbol) ~ '^[A-Z]{6}=X$'
      AND NOT EXISTS (
          SELECT 1 FROM fx_rates f
          WHERE f.currency_from = upper(substr(hp.symbol, 1, 3))
            AND f.currency_to   = upper(substr(hp.symbol, 4, 3))
            AND f.date = hp.date);
    IF stranded > 0 THEN
        RAISE EXCEPTION 'fx backfill left % pair row(s) behind', stranded;
    END IF;
END $$;
