-- The tests of a run with a failure limit that have failed for good so far,
-- kept as results arrive so each batch need not count every result again.
-- It stops growing at the limit, when the run stops.
ALTER TABLE suite_runs ADD COLUMN failed_tests uuid[] NOT NULL DEFAULT '{}';

UPDATE suite_runs r SET failed_tests = coalesce((
    SELECT array_agg(DISTINCT t.test_id) FROM test_results t
    WHERE t.suite_run_id = r.id AND t.final AND t.status IN ('failed', 'timed_out')
  ), '{}')
WHERE r.status = 'running' AND r.max_failures IS NOT NULL;
