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

-- Both backfills obey one rule: one distinct **number** per key, or a raise.
--
-- `historical_prices` is keyed `(symbol, date)` with `symbol TEXT`, and every lookup here
-- folds case. So more than one of its rows can reach the same key in the new tables:
-- `SWDA` and `swda`, `EURUSD=X` and `eurusd=x`, a label and a resolved provider symbol.
-- Picking one of those by row order is a wrong number on a tax statement with nothing to
-- show a choice was made, so the migration collects the values per key and raises, naming
-- the key and every value it saw. When the values agree there is nothing to choose, and one
-- value is all that is written.
--
-- **Agreement is numeric, not textual.** `close_price` is TEXT and nothing normalised it on
-- the way in, so `100`, `100.0` and `100.00` are three texts for one price. Refusing on
-- text would stop a deploy over a formatting difference nobody can see on a report, which is
-- not a disagreement worth a crashloop: what has to be decided is which *price* was recorded,
-- and two spellings of one price decide themselves. So each group is compared as a number,
-- and the text that survives is the provider spelling's where one exists — the text a fresh
-- fetch would have written — with the label's text as the fallback.
--
-- A close that does not parse as a number at all is the exception, and it stays strict: it
-- cannot be compared to anything, and a migration that guesses when it cannot compare is the
-- one this file exists to refuse. Unparseable values therefore fall back to textual
-- comparison, so any difference in a group containing one raises.
DO $$
DECLARE
    fx_mismatch record;
    mismatch record;
    unlanded record;
    stranded_fx bigint;
BEGIN
    -- FX first: it is the half that needs no asset, so a failure here cannot be confused
    -- with a symbol that matched nothing. `EURUSD=X` and `eurusd=x` are one pair and both
    -- reach fx_rates('EUR','USD',date), so an insert without this check would keep
    -- whichever row the scan happened to reach first.
    FOR fx_mismatch IN
        SELECT upper(substr(symbol, 1, 3)) AS currency_from,
               upper(substr(symbol, 4, 3)) AS currency_to,
               date,
               count(DISTINCT close_price) AS distinct_closes,
               string_agg(DISTINCT quote_literal(close_price), ', '
                          ORDER BY quote_literal(close_price)) AS closes
        FROM historical_prices
        WHERE upper(symbol) ~ '^[A-Z]{6}=X$'
        GROUP BY currency_from, currency_to, date
        HAVING (count(*) FILTER (WHERE NOT pg_input_is_valid(close_price, 'numeric')) > 0
                    AND count(DISTINCT close_price) > 1)
               OR (count(*) FILTER (WHERE NOT pg_input_is_valid(close_price, 'numeric')) = 0
                       AND count(DISTINCT
                               CASE WHEN pg_input_is_valid(close_price, 'numeric')
                                    THEN close_price::numeric END) > 1)
        ORDER BY currency_from, currency_to, date
    LOOP
        RAISE EXCEPTION 'fx pair %/% on %: % distinct closes: %',
            fx_mismatch.currency_from, fx_mismatch.currency_to, fx_mismatch.date,
            fx_mismatch.distinct_closes, fx_mismatch.closes;
    END LOOP;

    -- One value per pair-date. The check above proved every value in the group is one number,
    -- so which of its texts survives is cosmetic; `min` keeps the choice deterministic. There
    -- is no provider spelling to prefer on this half — every spelling of a pair is the same
    -- pair once case is folded.
    INSERT INTO fx_rates (currency_from, currency_to, date, close_price)
    SELECT upper(substr(symbol, 1, 3)), upper(substr(symbol, 4, 3)), date, min(close_price)
    FROM historical_prices
    WHERE upper(symbol) ~ '^[A-Z]{6}=X$'
    GROUP BY 1, 2, 3
    ON CONFLICT DO NOTHING;

    -- Asset closes. Every spelling an asset claims is collected — its label, and every
    -- resolved provider symbol it holds (one per provider) — and every `historical_prices`
    -- row any of them reaches is a candidate for that (asset, date). Case is not part of a
    -- spelling: the join is on `upper(symbol)`, so `SWDA` and `swda` are the same claim and
    -- both are candidates.
    --
    -- The claim set is written out in each statement rather than cached in a temp table, so
    -- this file behaves the same under `sqlx::migrate!` (one transaction for the file) and
    -- under `psql -f` (one transaction per statement).
    FOR mismatch IN
        WITH claimed AS (
            SELECT a.id AS asset_id, upper(a.symbol) AS spelling
            FROM assets a
            UNION
            SELECT i.asset_id, upper(i.provider_symbol)
            FROM asset_pricing_identity i
        ), matched AS (
            SELECT c.asset_id, hp.date, hp.close_price,
                   -- NULL for a close that is not a number: `count(DISTINCT ...)` ignores
                   -- NULLs, and the FILTER counts how many rows needed this one to be NULL.
                   CASE WHEN pg_input_is_valid(hp.close_price, 'numeric')
                        THEN hp.close_price::numeric END AS close_numeric
            FROM claimed c
            JOIN historical_prices hp ON upper(hp.symbol) = c.spelling
        )
        SELECT m.asset_id, a.symbol, m.date,
               count(DISTINCT m.close_price) AS distinct_closes,
               string_agg(DISTINCT quote_literal(m.close_price), ', '
                          ORDER BY quote_literal(m.close_price)) AS closes
        FROM matched m
        JOIN assets a ON a.id = m.asset_id
        GROUP BY m.asset_id, a.symbol, m.date
        HAVING (count(*) FILTER (WHERE m.close_numeric IS NULL) > 0
                    AND count(DISTINCT m.close_price) > 1)
               OR (count(*) FILTER (WHERE m.close_numeric IS NULL) = 0
                       AND count(DISTINCT m.close_numeric) > 1)
        ORDER BY m.asset_id, m.date
    LOOP
        RAISE EXCEPTION 'asset % (%): % distinct closes on %: %',
            mismatch.asset_id, mismatch.symbol, mismatch.distinct_closes, mismatch.date,
            mismatch.closes;
    END LOOP;

    -- One value per (asset, date). The check above proved every text in the group is one
    -- number, so the choice left is which spelling of it to store, and D3 already answers
    -- that: the provider's. That is also what every write after this migration produces, so
    -- a backfilled row is indistinguishable from a fetched one. The label's text is the
    -- fallback for the asset that never resolved.
    INSERT INTO asset_prices (asset_id, date, close_price)
    SELECT m.asset_id, m.date,
           (array_agg(m.close_price ORDER BY m.from_identity DESC, m.spelling))[1]
    FROM (
        WITH claimed AS (
            SELECT a.id AS asset_id, upper(a.symbol) AS spelling, false AS from_identity
            FROM assets a
            UNION
            SELECT i.asset_id, upper(i.provider_symbol), true
            FROM asset_pricing_identity i
        )
        SELECT c.asset_id, hp.date, hp.close_price, c.from_identity, c.spelling
        FROM claimed c
        JOIN historical_prices hp ON upper(hp.symbol) = c.spelling
    ) AS m
    GROUP BY m.asset_id, m.date
    ON CONFLICT DO NOTHING;

    -- Guard: a claimed row that produced no asset_prices row. Every case the insert can
    -- currently produce lands as nothing here, and that is the argument for keeping it: a
    -- guard that cannot fire is cheap, and a claimed close that went missing silently is
    -- the bug this file exists to prevent.
    FOR unlanded IN
        WITH claimed AS (
            SELECT a.id AS asset_id, upper(a.symbol) AS spelling
            FROM assets a
            UNION
            SELECT i.asset_id, upper(i.provider_symbol)
            FROM asset_pricing_identity i
        ), matched AS (
            SELECT c.asset_id, hp.date
            FROM claimed c
            JOIN historical_prices hp ON upper(hp.symbol) = c.spelling
        )
        SELECT DISTINCT m.asset_id, a.symbol, m.date
        FROM matched m
        JOIN assets a ON a.id = m.asset_id
        WHERE NOT EXISTS (
            SELECT 1 FROM asset_prices ap
            WHERE ap.asset_id = m.asset_id AND ap.date = m.date)
        ORDER BY m.asset_id, m.date
    LOOP
        RAISE EXCEPTION 'asset % (%): claimed close on % produced no asset_prices row',
            unlanded.asset_id, unlanded.symbol, unlanded.date;
    END LOOP;

    -- Guard: an FX-shaped row whose value is not the one fx_rates carries. Matching the
    -- value as well as the key is what makes this a post-condition rather than an
    -- existence check — the key alone is satisfied by the other spelling's row, which is
    -- exactly the mistake the conflict check above exists to prevent.
    SELECT count(*) INTO stranded_fx
    FROM historical_prices hp
    WHERE upper(hp.symbol) ~ '^[A-Z]{6}=X$'
      AND NOT EXISTS (
          SELECT 1 FROM fx_rates f
          WHERE f.currency_from = upper(substr(hp.symbol, 1, 3))
            AND f.currency_to   = upper(substr(hp.symbol, 4, 3))
            AND f.date = hp.date
            AND (CASE WHEN pg_input_is_valid(f.close_price, 'numeric')
                        AND pg_input_is_valid(hp.close_price, 'numeric')
                      THEN f.close_price::numeric = hp.close_price::numeric
                      ELSE f.close_price = hp.close_price END));
    IF stranded_fx > 0 THEN
        RAISE EXCEPTION 'fx backfill left % pair row(s) behind', stranded_fx;
    END IF;
END $$;
