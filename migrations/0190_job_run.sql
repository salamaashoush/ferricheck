-- The run a job recorded. runs is partitioned by its id, so a run is found
-- by id in one partition, where finding it by job would need an index on
-- every partition.
ALTER TABLE jobs ADD COLUMN run_id uuid;

UPDATE jobs j SET run_id = r.id FROM runs r WHERE r.job_id = j.id;
