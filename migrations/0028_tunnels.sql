-- Tunnels: an agent inside a customer's network opens TCP connections
-- there for jobs running on other pools. A tunnel belongs to one project
-- and carries one token, stored hashed, that its agents present, and an
-- allowlist the control plane checks before routing a connection and the
-- agent checks again on the addresses it resolves.
--
-- An ephemeral tunnel is one `ferricheck run --tunnel` opened for a single
-- run. Ending it closes it (no token, no agents) rather than deleting it,
-- so the run's streams stay readable until they age out with it.
CREATE TABLE tunnels (
  id               uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id           uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id       uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  name             text NOT NULL,
  allowlist        text[] NOT NULL DEFAULT '{}',
  ephemeral        boolean NOT NULL DEFAULT false,
  token_hash       bytea UNIQUE,
  token_rotated_at timestamptz NOT NULL DEFAULT now(),
  created_by       uuid REFERENCES users(id) ON DELETE SET NULL,
  api_key_id       uuid REFERENCES api_keys(id) ON DELETE SET NULL,
  created_at       timestamptz NOT NULL DEFAULT now(),
  updated_at       timestamptz NOT NULL DEFAULT now(),
  closed_at        timestamptz,
  UNIQUE (project_id, id),
  CHECK (closed_at IS NULL OR ephemeral)
);
CREATE UNIQUE INDEX tunnels_name ON tunnels (project_id, name) WHERE closed_at IS NULL;
CREATE INDEX tunnels_org ON tunnels (org_id);

-- One row per connection of an agent, naming the replica that holds it, as
-- browser_sessions names the replica relaying a session; other replicas
-- route a tunnel's streams to it. The holding replica renews seen_at while
-- the connection lives, so the rows of a replica that died stop counting
-- and are swept.
CREATE TABLE tunnel_agents (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  tunnel_id    uuid NOT NULL REFERENCES tunnels(id) ON DELETE CASCADE,
  agent_id     uuid NOT NULL,
  connection   smallint NOT NULL,
  hostname     text,
  version      text,
  address      text,
  replica      uuid NOT NULL,
  relay_url    text,
  connected_at timestamptz NOT NULL DEFAULT now(),
  seen_at      timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX tunnel_agents_tunnel ON tunnel_agents (tunnel_id, seen_at);
CREATE INDEX tunnel_agents_replica ON tunnel_agents (replica);

-- What each job sent through a tunnel, one row per job, target and outcome
-- rather than per connection, since one page load opens dozens. Jobs are
-- deleted days after they finish, so the row keeps what it was for.
CREATE TABLE tunnel_streams (
  tunnel_id       uuid NOT NULL REFERENCES tunnels(id) ON DELETE CASCADE,
  job_id          uuid NOT NULL,
  job_kind        text NOT NULL,
  check_id        uuid REFERENCES checks(id) ON DELETE SET NULL,
  suite_run_id    uuid REFERENCES suite_runs(id) ON DELETE SET NULL,
  session_id      uuid REFERENCES browser_sessions(id) ON DELETE SET NULL,
  host            text NOT NULL,
  port            integer NOT NULL,
  outcome         text NOT NULL CHECK (outcome IN ('ok', 'refused', 'unreachable', 'no_agent', 'timeout')),
  streams         integer NOT NULL,
  bytes_up        bigint NOT NULL,
  bytes_down      bigint NOT NULL,
  duration_ms     bigint NOT NULL,
  max_duration_ms integer NOT NULL,
  error           text,
  first_at        timestamptz NOT NULL,
  last_at         timestamptz NOT NULL,
  PRIMARY KEY (tunnel_id, job_id, host, port, outcome)
);
CREATE INDEX tunnel_streams_recent ON tunnel_streams (tunnel_id, last_at DESC);
CREATE INDEX tunnel_streams_age ON tunnel_streams (last_at);

-- What names a tunnel. A check's tunnel is held against deletion, as its
-- environment is; a suite run or session outlives its tunnel.
ALTER TABLE checks ADD COLUMN tunnel_id uuid,
  ADD FOREIGN KEY (project_id, tunnel_id) REFERENCES tunnels (project_id, id);
CREATE INDEX checks_tunnel ON checks (tunnel_id) WHERE tunnel_id IS NOT NULL;
ALTER TABLE suite_runs ADD COLUMN tunnel_id uuid,
  ADD FOREIGN KEY (project_id, tunnel_id) REFERENCES tunnels (project_id, id) ON DELETE SET NULL (tunnel_id);
-- A run whose web servers run where it was started, behind its tunnel:
-- workers start none of their own.
ALTER TABLE suite_runs ADD COLUMN skip_web_server boolean NOT NULL DEFAULT false;
ALTER TABLE browser_sessions ADD COLUMN tunnel_id uuid,
  ADD FOREIGN KEY (project_id, tunnel_id) REFERENCES tunnels (project_id, id) ON DELETE SET NULL (tunnel_id);

-- A check's versions keep the tunnel it goes through.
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
$$;

-- The tunnel a job's traffic leaves through, fixed when a runner starts
-- it, from what the job runs.
ALTER TABLE jobs ADD COLUMN tunnel_id uuid REFERENCES tunnels(id) ON DELETE SET NULL;

CREATE FUNCTION job_tunnel(j jobs) RETURNS uuid
LANGUAGE sql STABLE AS $$
  SELECT CASE j.kind
    WHEN 'run' THEN (SELECT c.tunnel_id FROM checks c WHERE c.id = j.check_id)
    WHEN 'trial' THEN (SELECT t.id FROM tunnels t
                       WHERE t.id = (j.payload->>'tunnelId')::uuid AND t.org_id = j.org_id AND t.closed_at IS NULL)
    WHEN 'session' THEN (SELECT s.tunnel_id FROM browser_sessions s WHERE s.id = j.browser_session_id)
    WHEN 'suite' THEN (SELECT r.tunnel_id FROM suite_units u JOIN suite_runs r ON r.id = u.suite_run_id
                       WHERE u.id = j.suite_unit_id)
  END
$$;
