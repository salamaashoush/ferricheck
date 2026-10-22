-- Named environments of a project (staging, production). A check targets one
-- or none; the environment's variables and secrets override the project's.
CREATE TABLE environments (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id     uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  name       text NOT NULL CHECK (name ~ '^[a-z0-9][a-z0-9_-]{0,62}$'),
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE (project_id, name),
  -- The target of the (project_id, environment_id) keys below, so a value or
  -- a check can only name an environment of its own project.
  UNIQUE (project_id, id)
);

-- Values checks read exactly like secrets, kept and shown in clear and never
-- redacted. A name is a secret or a variable at one scope, never both; the
-- API refuses the second under an advisory lock on the name.
CREATE TABLE variables (
  id             uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id         uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id     uuid REFERENCES projects(id) ON DELETE CASCADE,
  environment_id uuid,
  name           text NOT NULL CHECK (name ~ '^[A-Z_][A-Z0-9_]{0,63}$'),
  value          text NOT NULL CHECK (octet_length(value) <= 16384),
  created_at     timestamptz NOT NULL DEFAULT now(),
  updated_at     timestamptz NOT NULL DEFAULT now(),
  -- A foreign key with a null column is not checked, so an environment
  -- without its project would slip past it.
  CHECK (environment_id IS NULL OR project_id IS NOT NULL),
  FOREIGN KEY (project_id, environment_id) REFERENCES environments (project_id, id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX variables_name ON variables (
  org_id,
  coalesce(project_id, '00000000-0000-0000-0000-000000000000'::uuid),
  coalesce(environment_id, '00000000-0000-0000-0000-000000000000'::uuid),
  name
);

ALTER TABLE secrets
  ADD COLUMN environment_id uuid,
  ADD CHECK (environment_id IS NULL OR project_id IS NOT NULL),
  ADD FOREIGN KEY (project_id, environment_id) REFERENCES environments (project_id, id) ON DELETE CASCADE;
DROP INDEX secrets_name;
CREATE UNIQUE INDEX secrets_name ON secrets (
  org_id,
  coalesce(project_id, '00000000-0000-0000-0000-000000000000'::uuid),
  coalesce(environment_id, '00000000-0000-0000-0000-000000000000'::uuid),
  name
);

-- A check's environment, and its own variable values over every scope's.
-- Deleting an environment checks still target is refused, rather than
-- quietly pointing a production check at no environment at all.
ALTER TABLE checks
  ADD COLUMN environment_id uuid,
  ADD COLUMN variables jsonb NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(variables) = 'object'),
  ADD FOREIGN KEY (project_id, environment_id) REFERENCES environments (project_id, id);
CREATE INDEX checks_environment ON checks (environment_id) WHERE environment_id IS NOT NULL;

-- A deploy manages one project and environment, so the same declaration
-- deployed to staging and to production holds the same keys twice.
DROP INDEX checks_key;
CREATE UNIQUE INDEX checks_key ON checks (
  project_id,
  coalesce(environment_id, '00000000-0000-0000-0000-000000000000'::uuid),
  key
) WHERE key IS NOT NULL;

CREATE OR REPLACE FUNCTION check_definition(c checks) RETURNS jsonb LANGUAGE sql STABLE AS $$
  SELECT jsonb_build_object(
    'projectId', c.project_id,
    'environmentId', c.environment_id,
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
$$;
