-- no-transaction
-- The head of each organization's queue at a location, in the order a
-- claim ranks it, so a claim reads a window of it rather than sorting the
-- location's whole backlog. Built concurrently: jobs takes writes while it
-- builds.
CREATE INDEX CONCURRENTLY jobs_queue_rank
  ON jobs (location_id, org_id, resource, priority DESC, (coalesce(deadline, scheduled_at)), id)
  WHERE status = 'queued';
