ALTER TABLE checks
  ADD COLUMN retry_delay_seconds integer NOT NULL DEFAULT 0 CHECK (retry_delay_seconds BETWEEN 0 AND 600),
  ADD COLUMN retry_backoff text NOT NULL DEFAULT 'fixed' CHECK (retry_backoff IN ('fixed', 'linear', 'exponential')),
  ADD COLUMN location_quorum smallint NOT NULL DEFAULT 1 CHECK (location_quorum BETWEEN 1 AND 50),
  ADD COLUMN run_strategy text NOT NULL DEFAULT 'parallel' CHECK (run_strategy IN ('parallel', 'round_robin'));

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
    'tags', to_jsonb(c.tags),
    'locations', coalesce(
      (SELECT jsonb_agg(location_id ORDER BY location_id) FROM check_locations
       WHERE check_id = c.id AND location_id <> '00000000-0000-0000-0000-000000000001'),
      '[]'::jsonb))
$$;
