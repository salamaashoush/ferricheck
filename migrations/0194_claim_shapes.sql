-- The claim reads each shape of work its runner can run, never the others.
--
-- Matching a window only after reading it let work a runner cannot run
-- (another browser, labels of a runner that is down, another isolation)
-- fill an organization's head, so a runner with room was offered nothing
-- while work it could run waited behind. The windows are now keyed by
-- organization, resource and shape (job_shape), found one index probe per
-- group. Each group is matched against the runner once, from its first
-- job, and only matching groups are read, so a backlog of unrunnable work
-- costs one probe however deep it is.
--
-- A project the location no longer runs is still filtered row by row:
-- narrowing a location's projects calls off their waiting work in the same
-- transaction, so such work never heads a queue.
--
-- Each group's window holds the claim's `room`, or its share of `depth`
-- among the groups read in that window's index, as each organization's
-- did before; an organization with several shapes is read once per shape.
DROP FUNCTION claim_candidates(uuid, uuid, text[], text[], text[], text, boolean, bigint, bigint, bigint, float8);

CREATE FUNCTION claim_candidates(
  location uuid, only_org uuid, runner_kinds text[], runner_browsers text[], runner_labels text[], runner_isolation text,
  browser_slots boolean, browser_room bigint, room bigint, depth bigint, aging_seconds float8
) RETURNS TABLE (id uuid, org_id uuid, resource text, kind text, priority smallint, scheduled_at timestamptz,
                 due_by timestamptz)
LANGUAGE sql STABLE AS $$
  WITH RECURSIVE open_groups AS (
    (SELECT j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation) AS shape,
            j.kind, j.browser, j.browsers, j.labels, j.isolation
     FROM jobs j
     WHERE j.location_id = location AND queue_open_at(j.status, j.deadline, j.scheduled_at) IS NOT NULL
       AND (only_org IS NULL OR j.org_id = only_org)
     ORDER BY j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation)
     LIMIT (SELECT 1))
    UNION ALL
    SELECT n.* FROM open_groups g CROSS JOIN LATERAL (
      SELECT j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation) AS shape,
             j.kind, j.browser, j.browsers, j.labels, j.isolation
      FROM jobs j
      WHERE j.location_id = location AND queue_open_at(j.status, j.deadline, j.scheduled_at) IS NOT NULL
        AND (j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation))
            > (g.org_id, g.resource, g.shape)
        AND (only_org IS NULL OR j.org_id = only_org)
      ORDER BY j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation)
      LIMIT (SELECT 1)
    ) n
  ),
  live_groups AS (
    (SELECT j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation) AS shape,
            j.kind, j.browser, j.browsers, j.labels, j.isolation
     FROM jobs j
     WHERE j.location_id = location AND queue_deadline(j.status, j.deadline) IS NOT NULL
       AND (only_org IS NULL OR j.org_id = only_org)
     ORDER BY j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation)
     LIMIT (SELECT 1))
    UNION ALL
    SELECT n.* FROM live_groups g CROSS JOIN LATERAL (
      SELECT j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation) AS shape,
             j.kind, j.browser, j.browsers, j.labels, j.isolation
      FROM jobs j
      WHERE j.location_id = location AND queue_deadline(j.status, j.deadline) IS NOT NULL
        AND (j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation))
            > (g.org_id, g.resource, g.shape)
        AND (only_org IS NULL OR j.org_id = only_org)
      ORDER BY j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation)
      LIMIT (SELECT 1)
    ) n
  ),
  aging_groups AS (
    (SELECT j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation) AS shape,
            j.kind, j.browser, j.browsers, j.labels, j.isolation
     FROM jobs j
     WHERE j.location_id = location AND queue_aging_at(j.status, j.priority, j.scheduled_at) IS NOT NULL
     ORDER BY j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation)
     LIMIT (SELECT 1))
    UNION ALL
    SELECT n.* FROM aging_groups g CROSS JOIN LATERAL (
      SELECT j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation) AS shape,
             j.kind, j.browser, j.browsers, j.labels, j.isolation
      FROM jobs j
      WHERE j.location_id = location AND queue_aging_at(j.status, j.priority, j.scheduled_at) IS NOT NULL
        AND (j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation)) > (g.resource, g.shape)
      ORDER BY j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation)
      LIMIT (SELECT 1)
    ) n
  ),
  resources (resource) AS (
    SELECT 'cpu' UNION ALL SELECT 'browser' WHERE browser_room > 0
  ),
  pool AS (
    SELECT l.isolation, l.all_projects FROM locations l WHERE l.id = location
  ),
  open_matched AS (
    SELECT g.org_id, g.resource, g.shape FROM open_groups g
    WHERE g.resource IN (SELECT resource FROM resources)
      AND job_matches(g.kind, g.resource, g.browser, g.browsers, g.labels, g.isolation,
                      runner_kinds, runner_browsers, runner_labels, runner_isolation, browser_slots)
      AND pool_admits((SELECT isolation FROM pool), g.kind, g.browser, runner_isolation)
  ),
  live_matched AS (
    SELECT g.org_id, g.resource, g.shape FROM live_groups g
    WHERE g.resource IN (SELECT resource FROM resources)
      AND job_matches(g.kind, g.resource, g.browser, g.browsers, g.labels, g.isolation,
                      runner_kinds, runner_browsers, runner_labels, runner_isolation, browser_slots)
      AND pool_admits((SELECT isolation FROM pool), g.kind, g.browser, runner_isolation)
  ),
  aging_matched AS (
    SELECT g.resource, g.shape FROM aging_groups g
    WHERE g.resource IN (SELECT resource FROM resources)
      AND job_matches(g.kind, g.resource, g.browser, g.browsers, g.labels, g.isolation,
                      runner_kinds, runner_browsers, runner_labels, runner_isolation, browser_slots)
      AND pool_admits((SELECT isolation FROM pool), g.kind, g.browser, runner_isolation)
  ),
  windows AS (
    SELECT w.* FROM open_matched m CROSS JOIN LATERAL (
      SELECT j.* FROM jobs j
      WHERE j.location_id = location AND j.org_id = m.org_id AND j.resource = m.resource
        AND job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation) = m.shape
        AND queue_open_at(j.status, j.deadline, j.scheduled_at) <= now()
      ORDER BY j.priority DESC, queue_open_at(j.status, j.deadline, j.scheduled_at), j.id
      LIMIT (SELECT least(depth, greatest(room, depth / greatest(count(*), 1))) FROM open_matched)
    ) w
    UNION ALL
    SELECT w.* FROM live_matched m CROSS JOIN LATERAL (
      SELECT j.* FROM jobs j
      WHERE j.location_id = location AND j.org_id = m.org_id AND j.resource = m.resource
        AND job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation) = m.shape
        AND queue_deadline(j.status, j.deadline) > now()
      ORDER BY j.priority DESC, queue_deadline(j.status, j.deadline), j.id
      LIMIT (SELECT least(depth, greatest(room, depth / greatest(count(*), 1))) FROM live_matched)
    ) w
  ),
  heads AS (
    SELECT h.id, h.org_id, h.resource, h.kind, h.priority, h.scheduled_at, coalesce(h.deadline, h.scheduled_at)
    FROM windows h
    WHERE h.scheduled_at <= now()
      AND ((SELECT all_projects FROM pool) OR location_grants(location, h.project_id))
  ),
  oldest AS (
    SELECT o.id, o.org_id, o.resource, o.kind, o.priority, o.scheduled_at, coalesce(o.deadline, o.scheduled_at)
    FROM aging_matched m CROSS JOIN LATERAL (
      SELECT j.* FROM jobs j
      WHERE j.location_id = location AND j.resource = m.resource
        AND job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation) = m.shape
        AND queue_aging_at(j.status, j.priority, j.scheduled_at) <= now() - make_interval(secs => aging_seconds)
      ORDER BY queue_aging_at(j.status, j.priority, j.scheduled_at)
      LIMIT (SELECT least(depth, greatest(room, depth / greatest(count(*), 1))) FROM aging_matched)
    ) o
    WHERE (only_org IS NULL OR o.org_id = only_org)
      AND (o.deadline IS NULL OR o.deadline > now())
      AND ((SELECT all_projects FROM pool) OR location_grants(location, o.project_id))
  )
  SELECT * FROM heads
  UNION ALL
  SELECT * FROM oldest o WHERE o.id NOT IN (SELECT h.id FROM heads h)
$$;

-- What the claim reads its candidates through. A function with a setting
-- is never inlined, so each connection plans claim_candidates once and
-- keeps the plan: planned into every claim, its 4 MB of planner memory
-- left each backend holding about 11 MB, against 6.5 MB kept. A kept plan
-- may be generic and made while jobs was small, so it may not read jobs
-- whole; every read it makes has an index of its own.
CREATE FUNCTION claim_candidates_kept(
  location uuid, only_org uuid, runner_kinds text[], runner_browsers text[], runner_labels text[], runner_isolation text,
  browser_slots boolean, browser_room bigint, room bigint, depth bigint, aging_seconds float8
) RETURNS TABLE (id uuid, org_id uuid, resource text, kind text, priority smallint, scheduled_at timestamptz,
                 due_by timestamptz)
LANGUAGE sql STABLE SET enable_seqscan = off AS $$
  SELECT * FROM claim_candidates(location, only_org, runner_kinds, runner_browsers, runner_labels, runner_isolation,
                                 browser_slots, browser_room, room, depth, aging_seconds)
$$;

-- In the order of the claim's indexes, as before.
CREATE OR REPLACE FUNCTION queue_waiting(location uuid, only_org uuid, most bigint) RETURNS TABLE (queued bigint)
LANGUAGE sql STABLE AS $$
  SELECT count(*) FROM (
    (SELECT 1 FROM jobs j
     WHERE j.location_id = location AND queue_open_at(j.status, j.deadline, j.scheduled_at) <= now()
       AND (only_org IS NULL OR j.org_id = only_org)
     ORDER BY j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation), j.priority DESC,
              queue_open_at(j.status, j.deadline, j.scheduled_at)
     LIMIT (SELECT most))
    UNION ALL
    (SELECT 1 FROM jobs j
     WHERE j.location_id = location AND queue_deadline(j.status, j.deadline) > now() AND j.scheduled_at <= now()
       AND (only_org IS NULL OR j.org_id = only_org)
     ORDER BY j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation), j.priority DESC,
              queue_deadline(j.status, j.deadline)
     LIMIT (SELECT most))
    LIMIT (SELECT most)
  ) waiting
$$;
