-- Matter Workspace usage is priced in integer USD micros per million tokens
-- from the gateway's dated rate table, so sub-cent list prices are exact.
-- Each row also carries the cache-write and cache-read tokens Vertex reports
-- and the completion's cost, rounded up once to the whole micro. Rows written
-- in cents per million tokens convert exactly (one cent is 10,000 micros).
ALTER TABLE matter_workspace_usage ADD COLUMN cache_write_5m_tokens BIGINT NOT NULL DEFAULT 0 CHECK (cache_write_5m_tokens >= 0);
ALTER TABLE matter_workspace_usage ADD COLUMN cache_write_1h_tokens BIGINT NOT NULL DEFAULT 0 CHECK (cache_write_1h_tokens >= 0);
ALTER TABLE matter_workspace_usage ADD COLUMN cache_read_tokens BIGINT NOT NULL DEFAULT 0 CHECK (cache_read_tokens >= 0);
ALTER TABLE matter_workspace_usage ADD COLUMN input_rate_micros_per_mtok BIGINT CHECK (input_rate_micros_per_mtok >= 0);
ALTER TABLE matter_workspace_usage ADD COLUMN output_rate_micros_per_mtok BIGINT CHECK (output_rate_micros_per_mtok >= 0);
ALTER TABLE matter_workspace_usage ADD COLUMN cache_write_5m_rate_micros_per_mtok BIGINT NOT NULL DEFAULT 0 CHECK (cache_write_5m_rate_micros_per_mtok >= 0);
ALTER TABLE matter_workspace_usage ADD COLUMN cache_write_1h_rate_micros_per_mtok BIGINT NOT NULL DEFAULT 0 CHECK (cache_write_1h_rate_micros_per_mtok >= 0);
ALTER TABLE matter_workspace_usage ADD COLUMN cache_read_rate_micros_per_mtok BIGINT NOT NULL DEFAULT 0 CHECK (cache_read_rate_micros_per_mtok >= 0);
ALTER TABLE matter_workspace_usage ADD COLUMN cost_micros BIGINT CHECK (cost_micros >= 0);

DO $$
BEGIN
    UPDATE matter_workspace_usage
    SET input_rate_micros_per_mtok = input_rate_cents_per_mtok * 10000,
        output_rate_micros_per_mtok = output_rate_cents_per_mtok * 10000,
        cost_micros = ceil((input_tokens::NUMERIC * input_rate_cents_per_mtok
                            + output_tokens::NUMERIC * output_rate_cents_per_mtok) / 100)::BIGINT;
END $$;

ALTER TABLE matter_workspace_usage ALTER COLUMN input_rate_micros_per_mtok SET NOT NULL;
ALTER TABLE matter_workspace_usage ALTER COLUMN output_rate_micros_per_mtok SET NOT NULL;
ALTER TABLE matter_workspace_usage ALTER COLUMN cost_micros SET NOT NULL;
ALTER TABLE matter_workspace_usage DROP COLUMN input_rate_cents_per_mtok;
ALTER TABLE matter_workspace_usage DROP COLUMN output_rate_cents_per_mtok;
