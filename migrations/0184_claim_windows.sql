-- The queued jobs a claim at `location` ranks, as before, read so that what
-- a claim costs never follows a backlog, whatever the statistics say.
--
-- Each window is read from the head of its index and matched only after:
-- with matching inside the window the planner cannot tell how many rows
-- it must read to fill it. Every read names the queue keys (queue_open_at,
-- queue_deadline, queue_aging_at), which only the claim's own indexes hold,
-- so no index of every queued job can stand in for them; with statistics
-- taken while the queue was short, one did, and the claim read each
-- organization's whole queue. Each LIMIT is a sub-select the planner cannot
-- read as a number, so it plans for a fraction of the rows and an ordered
-- index read beats reading them all and sorting, at any estimate.
--
-- Work past its deadline is never read: work with a deadline is ordered by
-- it within its priority (jobs_queue_live), so the scan seeks past the
-- deadlines that have gone, and work without one (jobs_queue_open) has none
-- to miss.
--
-- No organization can be given more than `room` jobs by one claim, so each
-- window holds `room` at least: the claim's best jobs are always in them.
-- The rest of `depth`, which concurrent claims skipping each other's locks
-- walk into, is shared between the organizations waiting, so a claim reads
-- about `depth` jobs with one organization waiting and `room` for each of
-- a hundred. `kind` is returned so the claim can tell browser sessions,
-- which a plan limits on their own, from other work.
DROP FUNCTION claim_candidates(uuid, uuid, text[], text[], text[], text, boolean, bigint, bigint, float8);

CREATE FUNCTION claim_candidates(
  location uuid, only_org uuid, runner_kinds text[], runner_browsers text[], runner_labels text[], runner_isolation text,
  browser_slots boolean, browser_room bigint, room bigint, depth bigint, aging_seconds float8
) RETURNS TABLE (id uuid, org_id uuid, resource text, kind text, priority smallint, scheduled_at timestamptz,
                 due_by timestamptz)
LANGUAGE sql STABLE AS $$
  WITH RECURSIVE orgs AS (
    -- One probe of each index per organization, however long its queue.
    (SELECT least(
       (SELECT j.org_id FROM jobs j
        WHERE j.location_id = location AND queue_open_at(j.status, j.deadline, j.scheduled_at) IS NOT NULL
          AND (only_org IS NULL OR j.org_id = only_org)
        ORDER BY j.org_id LIMIT (SELECT 1)),
       (SELECT j.org_id FROM jobs j
        WHERE j.location_id = location AND queue_deadline(j.status, j.deadline) IS NOT NULL
          AND (only_org IS NULL OR j.org_id = only_org)
        ORDER BY j.org_id LIMIT (SELECT 1))) AS org_id)
    UNION ALL
    SELECT least(
      (SELECT j.org_id FROM jobs j
       WHERE j.location_id = location AND queue_open_at(j.status, j.deadline, j.scheduled_at) IS NOT NULL
         AND j.org_id > o.org_id AND (only_org IS NULL OR j.org_id = only_org)
       ORDER BY j.org_id LIMIT (SELECT 1)),
      (SELECT j.org_id FROM jobs j
       WHERE j.location_id = location AND queue_deadline(j.status, j.deadline) IS NOT NULL
         AND j.org_id > o.org_id AND (only_org IS NULL OR j.org_id = only_org)
       ORDER BY j.org_id LIMIT (SELECT 1)))
    FROM orgs o WHERE o.org_id IS NOT NULL
  ),
  waiting AS (
    SELECT o.org_id FROM orgs o WHERE o.org_id IS NOT NULL
  ),
  resources (resource) AS (
    SELECT 'cpu' UNION ALL SELECT 'browser' WHERE browser_room > 0
  ),
  pool AS (
    SELECT l.isolation, l.all_projects FROM locations l WHERE l.id = location
  ),
  windows AS (
    SELECT w.* FROM waiting o CROSS JOIN resources r CROSS JOIN LATERAL (
      (SELECT j.* FROM jobs j
       WHERE j.location_id = location AND j.org_id = o.org_id AND j.resource = r.resource
         AND queue_open_at(j.status, j.deadline, j.scheduled_at) <= now()
       ORDER BY j.priority DESC, queue_open_at(j.status, j.deadline, j.scheduled_at), j.id
       LIMIT (SELECT least(depth, greatest(room, depth / greatest(count(*), 1))) FROM waiting))
      UNION ALL
      (SELECT j.* FROM jobs j
       WHERE j.location_id = location AND j.org_id = o.org_id AND j.resource = r.resource
         AND queue_deadline(j.status, j.deadline) > now()
       ORDER BY j.priority DESC, queue_deadline(j.status, j.deadline), j.id
       LIMIT (SELECT least(depth, greatest(room, depth / greatest(count(*), 1))) FROM waiting))
    ) w
  ),
  heads AS (
    SELECT h.id, h.org_id, h.resource, h.kind, h.priority, h.scheduled_at, coalesce(h.deadline, h.scheduled_at)
    FROM windows h
    WHERE h.scheduled_at <= now()
      -- A location limited to chosen projects is never offered another
      -- project's work, whatever queued it there.
      AND ((SELECT all_projects FROM pool) OR location_grants(location, h.project_id))
      AND job_matches(h.kind, h.resource, h.browser, h.browsers, h.labels, h.isolation,
                      runner_kinds, runner_browsers, runner_labels, runner_isolation, browser_slots)
      AND pool_admits((SELECT isolation FROM pool), h.kind, h.browser, runner_isolation)
  ),
  oldest AS (
    SELECT o.id, o.org_id, o.resource, o.kind, o.priority, o.scheduled_at, coalesce(o.deadline, o.scheduled_at)
    FROM (
      SELECT j.* FROM jobs j
      WHERE j.location_id = location
        AND queue_aging_at(j.status, j.priority, j.scheduled_at) <= now() - make_interval(secs => aging_seconds)
      ORDER BY queue_aging_at(j.status, j.priority, j.scheduled_at) LIMIT (SELECT depth)
    ) o
    WHERE (only_org IS NULL OR o.org_id = only_org)
      AND (o.deadline IS NULL OR o.deadline > now())
      AND o.resource IN (SELECT resource FROM resources)
      AND ((SELECT all_projects FROM pool) OR location_grants(location, o.project_id))
      AND job_matches(o.kind, o.resource, o.browser, o.browsers, o.labels, o.isolation,
                      runner_kinds, runner_browsers, runner_labels, runner_isolation, browser_slots)
      AND pool_admits((SELECT isolation FROM pool), o.kind, o.browser, runner_isolation)
  )
  SELECT * FROM heads
  UNION ALL
  SELECT * FROM oldest o WHERE NOT EXISTS (SELECT 1 FROM heads h WHERE h.id = o.id)
$$;
