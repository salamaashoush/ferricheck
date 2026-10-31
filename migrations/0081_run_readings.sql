-- What each run read --------------------------------------------------------------

-- Written when a job is claimed and copied to its run: the environment it
-- ran in and, for each name its definition reads, where the value came
-- from (a test's own, the check's, its environment, its project, the
-- organization), which variable and version, and a plain value. Never a
-- secret's value.
ALTER TABLE jobs ADD COLUMN readings jsonb;
ALTER TABLE runs ADD COLUMN readings jsonb;

-- A run whose definition reads a name nothing defines, or whose secret its
-- store would not give, was never sent: the configuration's fault, not the
-- target's, so it is not judged.
ALTER TABLE runs DROP CONSTRAINT runs_error_cause_check,
  ADD CONSTRAINT runs_error_cause_check
    CHECK (error_cause IN ('check', 'platform', 'tunnel_offline', 'configuration'));
