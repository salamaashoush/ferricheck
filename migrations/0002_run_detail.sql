-- An attempt points at the run it retried, so a run page can show the whole
-- chain; the check's version says whether a comparison spans an edit.
ALTER TABLE runs ADD COLUMN retry_of uuid;
ALTER TABLE runs ADD COLUMN check_version integer;
ALTER TABLE jobs ADD COLUMN retry_of uuid;

-- What each location kept lately, read when a job is claimed to decide what
-- the job keeps: an outage keeps its first failures in full and samples the
-- rest, and a passing trace is kept at most hourly as the comparison baseline.
CREATE TABLE capture_state (
  check_id             uuid NOT NULL REFERENCES checks(id) ON DELETE CASCADE,
  location_id          uuid NOT NULL REFERENCES locations(id) ON DELETE CASCADE,
  kept_failures        integer NOT NULL DEFAULT 0,
  last_kept_failure_at timestamptz,
  last_baseline_at     timestamptz,
  PRIMARY KEY (check_id, location_id)
);

-- Heavy artifacts expire before the runs that point at them; maintenance
-- deletes the objects as they come due.
CREATE TABLE artifact_expiry (
  key        text PRIMARY KEY,
  expires_at timestamptz NOT NULL
);
CREATE INDEX artifact_expiry_due ON artifact_expiry (expires_at);
