-- A failed attempt can be retried from another of the check's locations, so
-- trouble on one location's own network never counts as the check failing.
ALTER TABLE checks ADD COLUMN retry_elsewhere boolean NOT NULL DEFAULT false;

-- A retry that runs away from the location whose run failed is judged for
-- that location: its state, quorum and incident, not the one it ran at.
ALTER TABLE jobs ADD COLUMN judged_location_id uuid REFERENCES locations(id) ON DELETE CASCADE;

-- Why an `error` run could not be judged. A platform error (runner lost, job
-- unpreparable) is kept for the run page but never counts against the check.
ALTER TABLE runs ADD COLUMN error_cause text CHECK (error_cause IN ('check', 'platform'));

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
    'retryElsewhere', c.retry_elsewhere,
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
