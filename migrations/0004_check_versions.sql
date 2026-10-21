-- Every saved definition of a check, so an edit can be compared with what
-- came before and undone.
CREATE TABLE check_versions (
  check_id   uuid NOT NULL REFERENCES checks(id) ON DELETE CASCADE,
  version    integer NOT NULL,
  definition jsonb NOT NULL,
  actor_user uuid REFERENCES users(id) ON DELETE SET NULL,
  actor_key  uuid REFERENCES api_keys(id) ON DELETE SET NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (check_id, version)
);

-- The check as the API's check input shapes it: what a client sends to
-- recreate this version. Heartbeats' control-plane location is implied.
CREATE FUNCTION check_definition(c checks) RETURNS jsonb LANGUAGE sql STABLE AS $$
  SELECT jsonb_build_object(
    'projectId', c.project_id,
    'name', c.name,
    'kind', c.kind,
    'config', c.config,
    'enabled', c.enabled,
    'intervalSeconds', c.interval_seconds,
    'timeoutMs', c.timeout_ms,
    'retries', c.retries,
    'degradedMs', c.degraded_ms,
    'failureThreshold', c.failure_threshold,
    'recoveryThreshold', c.recovery_threshold,
    'tags', to_jsonb(c.tags),
    'locations', coalesce(
      (SELECT jsonb_agg(location_id ORDER BY location_id) FROM check_locations
       WHERE check_id = c.id AND location_id <> '00000000-0000-0000-0000-000000000001'),
      '[]'::jsonb))
$$;

INSERT INTO check_versions (check_id, version, definition, created_at)
SELECT c.id, c.version, check_definition(c), c.updated_at FROM checks c;
