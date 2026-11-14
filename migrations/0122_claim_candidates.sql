-- The queued jobs a claim at `location` ranks, for a runner advertising
-- the rest: for each organization with work queued there (only `only_org`
-- on a private location) and each resource the runner has room for, a
-- window from the head of that organization's queue in rank order
-- (jobs_queue_rank), and a window of the location's oldest jobs, which
-- rank beside scheduled runs once they have waited `aging_seconds`. No
-- job further back in an organization's queue can rank inside the window,
-- so what a claim reads grows with the organizations waiting, not their
-- backlog.
CREATE FUNCTION claim_candidates(
  location uuid, only_org uuid, runner_kinds text[], runner_browsers text[], runner_labels text[], runner_isolation text,
  browser_slots boolean, browser_room bigint, depth bigint, aging_seconds float8
) RETURNS TABLE (id uuid, org_id uuid, resource text, priority smallint, scheduled_at timestamptz, due_by timestamptz)
LANGUAGE sql STABLE AS $$
  WITH RECURSIVE orgs AS (
    -- One index probe per organization, however long its queue.
    (SELECT j.org_id FROM jobs j
     WHERE j.location_id = location AND j.status = 'queued' AND (only_org IS NULL OR j.org_id = only_org)
     ORDER BY j.org_id LIMIT 1)
    UNION ALL
    SELECT (SELECT j.org_id FROM jobs j
            WHERE j.location_id = location AND j.status = 'queued' AND j.org_id > o.org_id
              AND (only_org IS NULL OR j.org_id = only_org)
            ORDER BY j.org_id LIMIT 1)
    FROM orgs o WHERE o.org_id IS NOT NULL
  ),
  resources (resource) AS (
    SELECT 'cpu' UNION ALL SELECT 'browser' WHERE browser_room > 0
  ),
  pool AS (
    SELECT l.isolation FROM locations l WHERE l.id = location
  ),
  heads AS (
    SELECT c.* FROM orgs o CROSS JOIN resources w CROSS JOIN LATERAL (
      SELECT j.id, j.org_id, j.resource, j.priority, j.scheduled_at, coalesce(j.deadline, j.scheduled_at)
      FROM jobs j
      WHERE j.location_id = location AND j.org_id = o.org_id AND j.resource = w.resource AND j.status = 'queued'
        AND j.scheduled_at <= now() AND (j.deadline IS NULL OR j.deadline > now())
        -- A location limited to chosen projects is never offered another
        -- project's work, whatever queued it there.
        AND location_grants(location, j.project_id)
        AND job_matches(j.kind, j.resource, j.browser, j.browsers, j.labels, j.isolation,
                        runner_kinds, runner_browsers, runner_labels, runner_isolation, browser_slots)
        AND pool_admits((SELECT isolation FROM pool), j.kind, j.browser, runner_isolation)
      ORDER BY j.priority DESC, coalesce(j.deadline, j.scheduled_at), j.id LIMIT depth
    ) c
    WHERE o.org_id IS NOT NULL
  ),
  oldest AS (
    -- The window is read before matching: with matching inside it the
    -- planner, which cannot estimate how many jobs a runner fits, may sort
    -- the location's whole backlog instead of reading the index.
    SELECT o.id, o.org_id, o.resource, o.priority, o.scheduled_at, coalesce(o.deadline, o.scheduled_at)
    FROM (
      SELECT j.* FROM jobs j
      WHERE j.location_id = location AND j.status = 'queued' AND (only_org IS NULL OR j.org_id = only_org)
        AND j.scheduled_at <= now() - make_interval(secs => aging_seconds)
        AND (j.deadline IS NULL OR j.deadline > now())
      ORDER BY j.scheduled_at LIMIT depth
    ) o
    WHERE o.resource IN (SELECT resource FROM resources)
      AND location_grants(location, o.project_id)
      AND job_matches(o.kind, o.resource, o.browser, o.browsers, o.labels, o.isolation,
                      runner_kinds, runner_browsers, runner_labels, runner_isolation, browser_slots)
      AND pool_admits((SELECT isolation FROM pool), o.kind, o.browser, runner_isolation)
  )
  SELECT * FROM heads UNION SELECT * FROM oldest
$$;
