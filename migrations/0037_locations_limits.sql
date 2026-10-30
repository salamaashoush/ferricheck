-- Labels a runner must carry, all of them, to run the check: one private
-- location with runners in two networks routes each check to the runners
-- that can reach its target. Copied onto the check's jobs as they queue.
ALTER TABLE checks
  ADD COLUMN runner_labels text[] NOT NULL DEFAULT '{}' CHECK (cardinality(runner_labels) <= 32);

-- The most jobs the location's runners hold at once, offered or leased.
-- The claim reads the count without locking the location, so concurrent
-- claims may pass it by one claim's batch.
ALTER TABLE locations
  ADD COLUMN max_running integer CHECK (max_running BETWEEN 1 AND 100000);

-- How many of `wanted` jobs a claim may take at the location: all of them
-- without a cap, otherwise what the cap leaves once the jobs held there
-- now are counted.
CREATE FUNCTION location_room(location uuid, wanted bigint) RETURNS bigint
LANGUAGE sql STABLE AS $$
  SELECT coalesce(
    (SELECT least(wanted, greatest(l.max_running - (
               SELECT count(*) FROM jobs j WHERE j.location_id = location AND j.status IN ('offered', 'leased')), 0))
     FROM locations l WHERE l.id = location AND l.max_running IS NOT NULL),
    wanted)
$$;

-- As before, and a check's jobs require the labels the check names. Work
-- that names its own labels (suite units) keeps them.
CREATE OR REPLACE FUNCTION job_requirements() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.resource IS NULL THEN
    NEW.browser := job_browser(NEW.kind, NEW.payload,
                               (SELECT c.kind FROM checks c WHERE c.id = NEW.check_id),
                               (SELECT c.config FROM checks c WHERE c.id = NEW.check_id));
    NEW.browsers := job_browsers(NEW.kind, NEW.payload,
                                 (SELECT c.kind FROM checks c WHERE c.id = NEW.check_id),
                                 (SELECT c.config FROM checks c WHERE c.id = NEW.check_id));
    NEW.resource := CASE WHEN NEW.browser IS NULL THEN 'cpu' ELSE 'browser' END;
  END IF;
  IF NEW.priority IS NULL THEN
    NEW.priority := job_priority(NEW.kind, NEW.trigger);
  END IF;
  IF NEW.check_id IS NOT NULL AND NEW.labels = '{}' THEN
    NEW.labels := coalesce((SELECT c.runner_labels FROM checks c WHERE c.id = NEW.check_id), '{}');
  END IF;
  IF job_runs_customer_code(NEW.kind, NEW.browser)
     AND (SELECT l.isolation FROM locations l WHERE l.id = NEW.location_id) = 'sandbox' THEN
    NEW.isolation := 'sandbox';
  END IF;
  RETURN NEW;
END $$;

-- As before, with the labels a check requires.
CREATE OR REPLACE FUNCTION check_definition(c checks) RETURNS jsonb LANGUAGE sql STABLE AS $$
  SELECT jsonb_build_object(
    'projectId', c.project_id,
    'environmentId', c.environment_id,
    'tunnelId', c.tunnel_id,
    'name', c.name,
    'kind', c.kind,
    'config', c.config,
    'variables', c.variables,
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
  -- Only when set, so versions saved before labels existed do not differ
  -- from the next one by an empty list.
  || CASE WHEN cardinality(c.runner_labels) > 0
          THEN jsonb_build_object('runnerLabels', to_jsonb(c.runner_labels)) ELSE '{}'::jsonb END
$$;
