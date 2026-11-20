-- Where a job stands in its location's queue, null once it has left it.
-- The claim's indexes are built on these rather than on `status`, so a
-- query naming them can be answered by those indexes alone: an index
-- covering every queued job (jobs_queued, jobs_active) is of no use to it,
-- whatever the statistics say about how many jobs are queued.

-- Queued work with no deadline of its own, from when it may start.
CREATE FUNCTION queue_open_at(status text, deadline timestamptz, scheduled_at timestamptz) RETURNS timestamptz
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT CASE WHEN status = 'queued' AND deadline IS NULL THEN scheduled_at END
$$;

-- Queued work that must start by its deadline.
CREATE FUNCTION queue_deadline(status text, deadline timestamptz) RETURNS timestamptz
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT CASE WHEN status = 'queued' THEN deadline END
$$;

-- Queued work below a scheduled run's priority (job_priority), the only
-- work that waiting raises, from when it may start.
CREATE FUNCTION queue_aging_at(status text, priority smallint, scheduled_at timestamptz) RETURNS timestamptz
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT CASE WHEN status = 'queued' AND priority < 30 THEN scheduled_at END
$$;
