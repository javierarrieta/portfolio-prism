-- 0010: immutable transaction provenance.
-- Backfill from the owning asset's current portfolio, then lock the column down.
ALTER TABLE transactions ADD COLUMN provenance_portfolio_id BIGINT;

UPDATE transactions t
SET provenance_portfolio_id = a.portfolio_id
FROM assets a
WHERE a.id = t.asset_id;

ALTER TABLE transactions
    ALTER COLUMN provenance_portfolio_id SET NOT NULL;

CREATE INDEX transactions_provenance_portfolio_idx
    ON transactions (provenance_portfolio_id);

ALTER TABLE transactions
    ADD CONSTRAINT transactions_provenance_portfolio_id_fkey
    FOREIGN KEY (provenance_portfolio_id) REFERENCES portfolios(id)
    ON DELETE RESTRICT;
