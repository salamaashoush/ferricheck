-- no-transaction
-- Built concurrently so test_results continues taking writes while the index builds.
CREATE INDEX CONCURRENTLY IF NOT EXISTS test_results_fingerprint
  ON test_results (org_id, error_fingerprint)
  WHERE error_fingerprint IS NOT NULL;
