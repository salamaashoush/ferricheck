-- no-transaction
-- jobs_queue_open with each organization's work grouped by its shape, so a
-- claim reads only the shapes its runner can run.
CREATE INDEX CONCURRENTLY jobs_queue_open_shaped
  ON jobs (location_id, org_id, resource, job_shape(kind, browser, browsers, labels, isolation), priority DESC,
           queue_open_at(status, deadline, scheduled_at), id)
  WHERE queue_open_at(status, deadline, scheduled_at) IS NOT NULL;
