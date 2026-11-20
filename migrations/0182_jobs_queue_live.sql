-- no-transaction
-- The same for work that must start by its deadline, ordered by the
-- deadline within each priority, so a claim seeks past the jobs whose
-- deadline has gone, however many there are, rather than reading them.
CREATE INDEX CONCURRENTLY jobs_queue_live
  ON jobs (location_id, org_id, resource, priority DESC, queue_deadline(status, deadline), id)
  WHERE queue_deadline(status, deadline) IS NOT NULL;
