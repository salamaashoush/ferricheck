-- Browser checks record their tests where suites do. A check's script is a
-- one-file suite source scoped to the check, so its tests are `tests` rows
-- deleted with it, and every attempt of every test is a `test_results` row
-- beside the `runs` row that keeps the check's verdict. Runs recorded
-- before this keep rendering from their own detail; nothing is backfilled.

ALTER TABLE tests ADD COLUMN check_id uuid REFERENCES checks(id) ON DELETE CASCADE;
CREATE INDEX tests_check ON tests (check_id) WHERE check_id IS NOT NULL;

-- run_id is the monitor run an attempt was recorded with, and first_run_id
-- the first attempt of its retry chain, which groups a monitor's attempts
-- the way suite_run_id groups a suite's. runs is partitioned and dropped a
-- month at a time, so neither carries a foreign key; retention deletes the
-- results with their runs.
ALTER TABLE test_results ADD COLUMN run_id uuid;
ALTER TABLE test_results ADD COLUMN first_run_id uuid;
ALTER TABLE test_results ADD CONSTRAINT test_results_one_run CHECK (suite_run_id IS NULL OR run_id IS NULL);
CREATE UNIQUE INDEX test_results_monitor ON test_results (run_id, test_id) WHERE run_id IS NOT NULL;
CREATE INDEX test_results_chain ON test_results (first_run_id) WHERE first_run_id IS NOT NULL;
