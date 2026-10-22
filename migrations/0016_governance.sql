-- Audit entries keep who acted, by what means, as it stood at the time: the
-- ids stay without foreign keys, so deleting a user or revoking and deleting
-- a key leaves its entries attributable.
ALTER TABLE audit_log
  DROP CONSTRAINT audit_log_actor_user_fkey,
  DROP CONSTRAINT audit_log_actor_key_fkey,
  ADD COLUMN actor_name text,
  ADD COLUMN actor_email text,
  ADD COLUMN actor_key_name text,
  ADD COLUMN auth_method text NOT NULL DEFAULT 'system'
    CHECK (auth_method IN ('session', 'api_key', 'mcp', 'password', 'github', 'google', 'sso', 'scim', 'system')),
  ADD COLUMN mcp_client text,
  ADD COLUMN user_agent text;

UPDATE audit_log a SET actor_name = u.name, actor_email = u.email::text, auth_method = 'session'
FROM users u WHERE u.id = a.actor_user;
UPDATE audit_log a SET actor_key_name = k.name, auth_method = 'api_key'
FROM api_keys k WHERE k.id = a.actor_key;

CREATE INDEX audit_log_actor ON audit_log (org_id, (coalesce(actor_user, actor_key)), id DESC);
CREATE INDEX audit_log_target ON audit_log (org_id, target, id DESC);

-- One entry as the export, the stream and the API's JSON all spell it.
CREATE FUNCTION audit_entry_json(a audit_log) RETURNS jsonb LANGUAGE sql STABLE AS $$
  SELECT jsonb_build_object(
    'id', a.id,
    'createdAt', a.created_at,
    'action', a.action,
    'target', a.target,
    'data', a.data,
    'actor', jsonb_build_object(
      'kind', CASE WHEN a.actor_key IS NOT NULL THEN 'api_key' WHEN a.actor_user IS NOT NULL THEN 'user' ELSE 'system' END,
      'id', coalesce(a.actor_key, a.actor_user),
      'name', coalesce(a.actor_name, a.actor_key_name),
      'email', a.actor_email,
      'keyName', a.actor_key_name,
      'authMethod', a.auth_method,
      'mcpClient', a.mcp_client,
      'ip', host(a.ip),
      'userAgent', a.user_agent))
$$;

-- Per-organization data controls, each at most what the plan allows; NULL
-- takes the plan's maximum. An organization being deleted is invisible at
-- once and purged, artifacts first, by the maintenance loop.
ALTER TABLE organizations
  ADD COLUMN run_retention_days integer CHECK (run_retention_days BETWEEN 1 AND 3650),
  ADD COLUMN artifact_retention_days integer CHECK (artifact_retention_days BETWEEN 1 AND 3650),
  ADD COLUMN audit_retention_days integer CHECK (audit_retention_days BETWEEN 1 AND 3650),
  ADD COLUMN trace_capture text CHECK (trace_capture IN ('never', 'on_failure', 'always')),
  ADD COLUMN video_capture text CHECK (video_capture IN ('never', 'on_failure', 'always')),
  ADD COLUMN deletion_requested_at timestamptz;
CREATE INDEX organizations_deleting ON organizations (deletion_requested_at) WHERE deletion_requested_at IS NOT NULL;

-- Incident management targets, and the events a webhook subscribes to
-- beyond the incidents its routes send it.
ALTER TABLE alert_channels DROP CONSTRAINT alert_channels_kind_check;
ALTER TABLE alert_channels ADD CONSTRAINT alert_channels_kind_check
  CHECK (kind IN ('email', 'slack', 'webhook', 'pagerduty', 'discord', 'teams', 'jsm', 'incident_io', 'servicenow', 'jira'));
ALTER TABLE alert_channels
  ADD COLUMN events text[] NOT NULL DEFAULT '{}',
  -- Why delivery stopped on its own (an endpoint answering 410 Gone).
  ADD COLUMN disabled_reason text;
CREATE INDEX alert_channels_events ON alert_channels USING gin (events) WHERE enabled;

-- What the receiving end answered on the latest attempt. A replay is a new
-- row that keeps the original's id as its webhook-id, so a receiver that
-- deduplicates sees the same message.
ALTER TABLE notifications
  ADD COLUMN attempted_at timestamptz,
  ADD COLUMN response_status smallint,
  ADD COLUMN latency_ms integer,
  ADD COLUMN response_excerpt text,
  ADD COLUMN replay_of uuid REFERENCES notifications(id) ON DELETE SET NULL;
CREATE INDEX notifications_channel ON notifications (channel_id, id DESC);
CREATE INDEX notifications_pending_incident ON notifications (channel_id, incident_id, id) WHERE status = 'pending';

-- The record a channel created for an incident (a Jira issue), so later
-- events update it instead of creating another.
CREATE TABLE incident_links (
  incident_id  uuid NOT NULL REFERENCES incidents(id) ON DELETE CASCADE,
  channel_id   uuid NOT NULL REFERENCES alert_channels(id) ON DELETE CASCADE,
  external_key text NOT NULL,
  created_at   timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (incident_id, channel_id)
);

-- API rate limits shared by every replica, as GCRA: one theoretical arrival
-- time per key. Unlogged, because losing it in a crash only forgives a
-- window of requests, and every request writes it.
CREATE UNLOGGED TABLE rate_limits (
  key text PRIMARY KEY,
  tat timestamptz NOT NULL
) WITH (fillfactor = 70);

-- Takes one request from every key, or from none when any is over its
-- quota. Keys arrive sorted, so two requests lock shared keys in the same
-- order. For each key returns whether it had room and how far its arrival
-- time now runs ahead of the clock, from which the caller derives what
-- remains, when it resets, and when to retry.
CREATE FUNCTION rate_limit_take(keys text[], intervals double precision[], windows double precision[])
RETURNS TABLE (key text, allowed boolean, ahead double precision)
LANGUAGE plpgsql AS $$
DECLARE
  instant timestamptz := clock_timestamp();
  arrivals timestamptz[] := '{}';
  room boolean[] := '{}';
  everyone boolean := true;
  i int;
  arrival timestamptz;
BEGIN
  FOR i IN 1 .. cardinality(keys) LOOP
    -- An upsert takes the row's lock in the same statement that finds or
    -- creates it, so a concurrent sweep cannot delete it in between.
    INSERT INTO rate_limits AS r (key, tat) VALUES (keys[i], instant)
    ON CONFLICT ON CONSTRAINT rate_limits_pkey DO UPDATE SET tat = r.tat
    RETURNING greatest(r.tat, instant) INTO arrival;
    arrivals := arrivals || arrival;
    room := room || (arrival + make_interval(secs => intervals[i]) - instant <= make_interval(secs => windows[i]));
    everyone := everyone AND room[i];
  END LOOP;
  FOR i IN 1 .. cardinality(keys) LOOP
    IF everyone THEN
      UPDATE rate_limits r SET tat = arrivals[i] + make_interval(secs => intervals[i]) WHERE r.key = keys[i];
      key := keys[i];
      allowed := true;
      ahead := extract(epoch FROM arrivals[i] + make_interval(secs => intervals[i]) - instant);
    ELSE
      key := keys[i];
      allowed := room[i];
      ahead := extract(epoch FROM arrivals[i] - instant);
    END IF;
    RETURN NEXT;
  END LOOP;
END
$$;
