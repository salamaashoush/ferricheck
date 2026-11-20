-- no-transaction
-- jobs_queue_live with each organization's work grouped by its shape.
CREATE INDEX CONCURRENTLY jobs_queue_live_shaped
  ON jobs (location_id, org_id, resource, job_shape(kind, browser, browsers, labels, isolation), priority DESC,
           queue_deadline(status, deadline), id)
  WHERE queue_deadline(status, deadline) IS NOT NULL;
