-- 0010: immutable transaction provenance.
-- Backfill from the owning asset's current portfolio, then lock the column down.
-- The CREATE INDEX below takes a SHARE lock on `transactions` for the duration of the
-- build, so writes to that table pause briefly at upgrade; it is not concurrent.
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

-- Provenance is set once at insert. Enforce that in the database, not just by
-- convention in the write paths, so no future UPDATE can rewrite history.
CREATE FUNCTION transactions_provenance_immutable() RETURNS trigger AS $$
BEGIN
    IF NEW.provenance_portfolio_id IS DISTINCT FROM OLD.provenance_portfolio_id THEN
        RAISE EXCEPTION 'transactions.provenance_portfolio_id is immutable after creation';
    END IF;
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER transactions_provenance_immutable
    BEFORE UPDATE ON transactions
    FOR EACH ROW EXECUTE FUNCTION transactions_provenance_immutable();
