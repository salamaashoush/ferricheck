-- How bad a check's failure is, carried by the incidents it opens.
ALTER TABLE checks
  ADD COLUMN severity text NOT NULL DEFAULT 'major' CHECK (severity IN ('critical', 'major', 'minor'));

CREATE OR REPLACE FUNCTION check_definition(c checks) RETURNS jsonb LANGUAGE sql STABLE AS $$
  SELECT jsonb_build_object(
    'projectId', c.project_id,
    'name', c.name,
    'kind', c.kind,
    'config', c.config,
    'enabled', c.enabled,
    'intervalSeconds', c.interval_seconds,
    'timeoutMs', c.timeout_ms,
    'retries', c.retries,
    'retryDelaySeconds', c.retry_delay_seconds,
    'retryBackoff', c.retry_backoff,
    'degradedMs', c.degraded_ms,
    'failureThreshold', c.failure_threshold,
    'recoveryThreshold', c.recovery_threshold,
    'locationQuorum', c.location_quorum,
    'runStrategy', c.run_strategy,
    'severity', c.severity,
    'tags', to_jsonb(c.tags),
    'locations', coalesce(
      (SELECT jsonb_agg(location_id ORDER BY location_id) FROM check_locations
       WHERE check_id = c.id AND location_id <> '00000000-0000-0000-0000-000000000001'),
      '[]'::jsonb))
$$;

-- An incident someone opened by hand may name no check and has no runs; it
-- is resolved by hand too, never by a check recovering.
ALTER TABLE incidents
  ALTER COLUMN check_id DROP NOT NULL,
  ALTER COLUMN first_run_id DROP NOT NULL,
  ALTER COLUMN last_run_id DROP NOT NULL,
  ADD COLUMN manual boolean NOT NULL DEFAULT false,
  ADD COLUMN severity text NOT NULL DEFAULT 'major' CHECK (severity IN ('critical', 'major', 'minor')),
  ADD COLUMN assignee_id uuid REFERENCES users(id) ON DELETE SET NULL,
  ADD CONSTRAINT incidents_source CHECK (manual OR (check_id IS NOT NULL AND first_run_id IS NOT NULL));

-- Ordered steps, each paging its channels once the incident has been open
-- for the step's delay. Acknowledging the incident stops the steps not yet
-- reached. Positions run from 0 without gaps, and delays never decrease.
CREATE TABLE escalation_policies (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id     uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  name       text NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX escalation_policies_org ON escalation_policies (org_id);

CREATE TABLE escalation_steps (
  policy_id     uuid NOT NULL REFERENCES escalation_policies(id) ON DELETE CASCADE,
  position      smallint NOT NULL CHECK (position >= 0),
  delay_minutes integer NOT NULL CHECK (delay_minutes BETWEEN 0 AND 1440),
  -- A deleted channel is removed from the array; a step left empty pages no one.
  channel_ids   uuid[] NOT NULL,
  PRIMARY KEY (policy_id, position)
);

-- A route sends to one channel or to one escalation policy, and covers the
-- whole organization, a project, a check, or the checks carrying any of its
-- tags. remind_minutes repeats the alert while the incident stays open and
-- unacknowledged.
ALTER TABLE alert_routes
  ALTER COLUMN channel_id DROP NOT NULL,
  ADD COLUMN policy_id uuid REFERENCES escalation_policies(id) ON DELETE CASCADE,
  ADD COLUMN tags text[] NOT NULL DEFAULT '{}',
  ADD COLUMN remind_minutes integer CHECK (remind_minutes BETWEEN 5 AND 1440),
  ADD CONSTRAINT alert_routes_target CHECK (num_nonnulls(channel_id, policy_id) = 1),
  ADD CONSTRAINT alert_routes_scope CHECK (num_nonnulls(project_id, check_id) + (cardinality(tags) > 0)::int <= 1);

-- What a route still owes an incident: the next escalation step and when it
-- is due, and when the next reminder goes out. next_step also says which
-- steps were reached, so acknowledgement and resolution go to the people
-- who were paged. Acknowledging clears both times; resolving deletes the row.
CREATE TABLE incident_alerts (
  incident_id uuid NOT NULL REFERENCES incidents(id) ON DELETE CASCADE,
  route_id    uuid NOT NULL REFERENCES alert_routes(id) ON DELETE CASCADE,
  next_step   smallint NOT NULL DEFAULT 0,
  step_at     timestamptz,
  remind_at   timestamptz,
  PRIMARY KEY (incident_id, route_id)
);
CREATE INDEX incident_alerts_due ON incident_alerts ((least(step_at, remind_at)));

-- Runs inside a maintenance window, counted apart so availability can leave
-- them out. Rollups outlive the runs they summarise, so reports read these.
ALTER TABLE check_stats_hourly
  ADD COLUMN maintenance_runs integer NOT NULL DEFAULT 0,
  ADD COLUMN maintenance_failures integer NOT NULL DEFAULT 0;

-- A run with retries left is judged by its retry and never rolled up, so
-- only runs nothing retried are counted here.
UPDATE check_stats_hourly h SET
  maintenance_runs = least(m.runs, h.runs),
  maintenance_failures = least(m.failures, h.failures)
FROM (
  SELECT r.check_id, r.location_id, date_trunc('hour', r.started_at) AS hour,
         count(*)::int AS runs, (count(*) FILTER (WHERE r.status IN ('failed', 'error')))::int AS failures
  FROM runs r
  WHERE r.in_maintenance AND r.location_id IS NOT NULL
    AND NOT EXISTS (SELECT 1 FROM runs retry WHERE retry.retry_of = r.id)
  GROUP BY 1, 2, 3
) m
WHERE h.check_id = m.check_id AND h.location_id = m.location_id AND h.hour = m.hour;
