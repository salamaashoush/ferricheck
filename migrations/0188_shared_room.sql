-- The jobs each organization's runners hold at a location: all of them,
-- which fairness ranks by, and those its plan caps on a shared pool, with
-- a browser and without, sessions apart.
CREATE FUNCTION held_at(location uuid) RETURNS TABLE (org_id uuid, n bigint, cpu bigint, browser bigint)
LANGUAGE sql STABLE AS $$
  SELECT j.org_id, count(*),
         count(*) FILTER (WHERE j.resource = 'cpu' AND j.kind <> 'session'),
         count(*) FILTER (WHERE j.resource = 'browser' AND j.kind <> 'session')
  FROM jobs j
  WHERE j.location_id = location AND j.status IN ('offered', 'leased')
  GROUP BY j.org_id
$$;

-- How many more jobs an organization may hold at once on a pool every
-- organization shares (a public location), by its plan, those with a
-- browser counted apart, given the ones it holds there: `plans` pairs each
-- plan with its two limits, as the plan catalogue in the server defines
-- them. Sessions are held to the plan's own limit when they are opened.
CREATE FUNCTION shared_room(org uuid, held_cpu bigint, held_browser bigint, plans text[], cpu_caps bigint[],
                            browser_caps bigint[])
RETURNS TABLE (cpu bigint, browser bigint)
LANGUAGE sql STABLE AS $$
  SELECT greatest(p.cpu - held_cpu, 0), greatest(p.browser - held_browser, 0)
  FROM organizations o
  JOIN unnest(plans, cpu_caps, browser_caps) AS p(plan, cpu, browser) ON p.plan = o.plan
  WHERE o.id = org
$$;
