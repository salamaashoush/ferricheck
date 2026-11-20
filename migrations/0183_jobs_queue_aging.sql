-- no-transaction
-- A location's queued work that waiting raises, oldest first. Scheduled
-- runs are not in it, so the ones past their deadline never head it.
CREATE INDEX CONCURRENTLY jobs_queue_aging
  ON jobs (location_id, queue_aging_at(status, priority, scheduled_at))
  WHERE queue_aging_at(status, priority, scheduled_at) IS NOT NULL;
