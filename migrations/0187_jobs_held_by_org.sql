-- no-transaction
-- The jobs each organization's runners hold, for the claim on a public
-- location, which caps them by the organization's plan. Built concurrently:
-- jobs takes writes while it builds.
CREATE INDEX CONCURRENTLY jobs_held_by_org
  ON jobs (org_id, resource, location_id)
  WHERE status IN ('offered', 'leased') AND kind <> 'session';
