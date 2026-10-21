-- The steps of a test as it runs, replaced by each update from the runner.
ALTER TABLE jobs ADD COLUMN progress jsonb;
