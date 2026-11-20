-- no-transaction
-- jobs_queue_aging grouped by resource and shape.
CREATE INDEX CONCURRENTLY jobs_queue_aging_shaped
  ON jobs (location_id, resource, job_shape(kind, browser, browsers, labels, isolation),
           queue_aging_at(status, priority, scheduled_at))
  WHERE queue_aging_at(status, priority, scheduled_at) IS NOT NULL;
