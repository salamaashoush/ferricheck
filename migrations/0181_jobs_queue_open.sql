-- no-transaction
-- The head of each organization's queue at a location for work with no
-- deadline of its own, in the order a claim ranks it. Built concurrently:
-- jobs takes writes while it builds.
CREATE INDEX CONCURRENTLY jobs_queue_open
  ON jobs (location_id, org_id, resource, priority DESC, queue_open_at(status, deadline, scheduled_at), id)
  WHERE queue_open_at(status, deadline, scheduled_at) IS NOT NULL;
