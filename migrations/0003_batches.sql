-- Runs queued by one request (CI running every check tagged `smoke` after a
-- deploy) share a batch id, so their outcome is read back as one result.
ALTER TABLE jobs ADD COLUMN batch_id uuid;
CREATE INDEX jobs_batch ON jobs (batch_id) WHERE batch_id IS NOT NULL;
