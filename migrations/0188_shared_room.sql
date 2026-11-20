-- How many more jobs an organization may hold at once on the pools every
-- organization shares (public locations), by its plan, those with a browser
-- counted apart: `caps` pairs each plan with its two limits, as the plan
-- catalogue in the server defines them. Sessions are held to the plan's
-- own limit when they are opened, so they are not counted here.
CREATE FUNCTION shared_room(org uuid, plans text[], cpu_caps bigint[], browser_caps bigint[])
RETURNS TABLE (cpu bigint, browser bigint)
LANGUAGE sql STABLE AS $$
  SELECT greatest(p.cpu - h.cpu, 0), greatest(p.browser - h.browser, 0)
  FROM organizations o
  JOIN unnest(plans, cpu_caps, browser_caps) AS p(plan, cpu, browser) ON p.plan = o.plan
  CROSS JOIN LATERAL (
    SELECT count(*) FILTER (WHERE j.resource = 'cpu') AS cpu,
           count(*) FILTER (WHERE j.resource = 'browser') AS browser
    FROM jobs j JOIN locations l ON l.id = j.location_id
    WHERE j.org_id = o.id AND j.status IN ('offered', 'leased') AND j.kind <> 'session' AND l.org_id IS NULL
  ) h
  WHERE o.id = org
$$;
