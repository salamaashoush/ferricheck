-- contract: no release has shipped, so drafts and the jobs' link to them
-- go outright; no replica of an earlier release reads them.

-- The built-in agent. A run is one conversation with the model and the tool
-- calls it asks for, kept whole in its row so any replica can carry it on:
-- the transcript exactly as it was sent (thinking blocks must go back
-- unchanged), the tool calls of the last turn with how far each got, the
-- budget and what was spent. A replica holds a run by its lease and claims
-- it with FOR UPDATE SKIP LOCKED.
CREATE TABLE agent_runs (
  id                  uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id              uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id          uuid NOT NULL,
  kind                text NOT NULL CHECK (kind IN ('author', 'incident')),
  status              text NOT NULL DEFAULT 'queued'
                        CHECK (status IN ('queued', 'running', 'paused', 'succeeded', 'failed', 'stopped', 'cancelled')),
  -- Why a run that is over stopped, by name: completed, impossible, turns,
  -- minutes, dollars, cancelled, refused, allowance, silenced, error.
  stop_reason         text,
  summary             text,
  goal                text,
  url                 text,
  location_id         uuid REFERENCES locations(id) ON DELETE SET NULL,
  browser             text NOT NULL DEFAULT 'chromium',
  -- Variables the agent may have the runner type into a page, by name.
  credentials         text[] NOT NULL DEFAULT '{}',
  incident_id         uuid REFERENCES incidents(id) ON DELETE CASCADE,
  check_id            uuid REFERENCES checks(id) ON DELETE SET NULL,
  session_id          uuid REFERENCES browser_sessions(id) ON DELETE SET NULL,
  autonomy            text NOT NULL DEFAULT 'suggest' CHECK (autonomy IN ('suggest', 'checks', 'full')),
  model               text NOT NULL,
  max_turns           integer NOT NULL CHECK (max_turns > 0),
  max_seconds         integer NOT NULL CHECK (max_seconds > 0),
  max_micros          bigint NOT NULL CHECK (max_micros > 0),
  turns               integer NOT NULL DEFAULT 0,
  spent_micros        bigint NOT NULL DEFAULT 0,
  -- Time a tool call spent waiting on a person, which the clock does not
  -- count against the run.
  waited_ms           bigint NOT NULL DEFAULT 0,
  -- The system prompt and tool definitions as first sent, so every later
  -- request carries the same prefix.
  system              text,
  tools               jsonb,
  messages            jsonb NOT NULL DEFAULT '[]',
  -- The tool calls of the last assistant turn: id, name, input, state
  -- (pending, running, done) and result.
  pending             jsonb NOT NULL DEFAULT '[]',
  -- What the model is told with its next turn (a person handed the browser
  -- back, a proposal was decided).
  notes               jsonb NOT NULL DEFAULT '[]',
  result              jsonb,
  cancel_requested_at timestamptz,
  paused_at           timestamptz,
  lease_until         timestamptz,
  lease_holder        uuid,
  next_step_at        timestamptz NOT NULL DEFAULT now(),
  created_by          uuid REFERENCES users(id) ON DELETE SET NULL,
  created_via         text NOT NULL DEFAULT 'web' CHECK (created_via IN ('web', 'api', 'mcp', 'cli', 'system')),
  created_at          timestamptz NOT NULL DEFAULT now(),
  started_at          timestamptz,
  finished_at         timestamptz,
  updated_at          timestamptz NOT NULL DEFAULT now(),
  FOREIGN KEY (org_id, project_id) REFERENCES projects (org_id, id) ON DELETE CASCADE
);
CREATE INDEX agent_runs_project ON agent_runs (project_id, id DESC);
CREATE INDEX agent_runs_org ON agent_runs (org_id, id DESC);
CREATE INDEX agent_runs_due ON agent_runs (next_step_at) WHERE status IN ('queued', 'running');
CREATE INDEX agent_runs_incident ON agent_runs (incident_id, id DESC) WHERE incident_id IS NOT NULL;
-- An incident starts its agent once, whichever replica records the run
-- that opened it.
CREATE UNIQUE INDEX agent_runs_incident_once ON agent_runs (incident_id) WHERE created_via = 'system';

-- What a run did or proposes to do with a tool that changes something: a
-- check, an incident, a status page. One the project's autonomy allows is
-- done at once and kept as done; any other waits for a person.
CREATE TABLE agent_actions (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  run_id      uuid NOT NULL REFERENCES agent_runs(id) ON DELETE CASCADE,
  org_id      uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id  uuid NOT NULL,
  tool        text NOT NULL,
  input       jsonb NOT NULL,
  summary     text NOT NULL,
  -- For a check: the definition before and after.
  diff        jsonb,
  status      text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'rejected', 'done', 'failed')),
  autonomous  boolean NOT NULL DEFAULT false,
  result      jsonb,
  error       text,
  decided_by  uuid REFERENCES users(id) ON DELETE SET NULL,
  decided_at  timestamptz,
  created_at  timestamptz NOT NULL DEFAULT now(),
  FOREIGN KEY (org_id, project_id) REFERENCES projects (org_id, id) ON DELETE CASCADE
);
CREATE INDEX agent_actions_run ON agent_actions (run_id, id);
CREATE INDEX agent_actions_pending ON agent_actions (project_id, id) WHERE status = 'pending';

-- The run's own credential: a guest key holding the run's scopes in its
-- one project, never listed among the organization's keys and revoked when
-- the run ends. Requests carry it in-process only.
ALTER TABLE api_keys ADD COLUMN agent_run_id uuid REFERENCES agent_runs(id) ON DELETE CASCADE;
CREATE UNIQUE INDEX api_keys_agent_run ON api_keys (agent_run_id) WHERE agent_run_id IS NOT NULL;

-- A run's browser is an ordinary session that names the run; the
-- variables the run may have typed into its pages travel with its job.
ALTER TABLE browser_sessions ADD COLUMN agent_run_id uuid REFERENCES agent_runs(id) ON DELETE SET NULL;

-- What the agent may do on its own in a project, whether an incident
-- starts one, and the budgets its runs get there (by kind: turns, minutes,
-- cents), within the plan.
ALTER TABLE projects
  ADD COLUMN agent_incidents boolean NOT NULL DEFAULT false,
  ADD COLUMN agent_autonomy text NOT NULL DEFAULT 'suggest' CHECK (agent_autonomy IN ('suggest', 'checks', 'full')),
  ADD COLUMN agent_budgets jsonb NOT NULL DEFAULT '{}';

-- An organization's own Anthropic API key, sealed with its data key: its
-- model calls go out with it and are not metered. Only its last four
-- characters are ever shown.
ALTER TABLE organizations
  ADD COLUMN anthropic_key bytea,
  ADD COLUMN anthropic_key_hint text,
  ADD COLUMN anthropic_key_set_at timestamptz;

-- An entry an agent run wrote names the run it came from.
ALTER TABLE audit_log ADD COLUMN agent_run_id uuid;
ALTER TABLE audit_log DROP CONSTRAINT audit_log_auth_method_check;
ALTER TABLE audit_log ADD CONSTRAINT audit_log_auth_method_check
  CHECK (auth_method IN ('session', 'api_key', 'mcp', 'password', 'github', 'google', 'sso', 'scim', 'system', 'oidc',
                         'link', 'inbound', 'share_link', 'phone', 'agent'));
CREATE OR REPLACE FUNCTION audit_entry_json(a audit_log) RETURNS jsonb LANGUAGE sql STABLE AS $$
  SELECT jsonb_build_object(
    'id', a.id,
    'createdAt', a.created_at,
    'action', a.action,
    'target', a.target,
    'data', a.data,
    'actor', jsonb_build_object(
      'kind', CASE WHEN a.agent_run_id IS NOT NULL THEN 'agent'
                   WHEN a.actor_key IS NOT NULL THEN 'api_key'
                   WHEN a.actor_user IS NOT NULL THEN 'user' ELSE 'system' END,
      'id', coalesce(a.actor_key, a.actor_user),
      'name', coalesce(a.actor_name, a.actor_key_name),
      'email', a.actor_email,
      'keyName', a.actor_key_name,
      'authMethod', a.auth_method,
      'mcpClient', a.mcp_client,
      'agentRunId', a.agent_run_id,
      'ip', host(a.ip),
      'userAgent', a.user_agent))
$$;

-- Agent calls are their own feature; what drafts spent was the same work.
-- A call made with the organization's own key is kept but not metered.
ALTER TABLE ai_calls DROP CONSTRAINT ai_calls_feature_check;
UPDATE ai_calls SET feature = 'agent' WHERE feature = 'draft';
ALTER TABLE ai_calls ADD CONSTRAINT ai_calls_feature_check CHECK (feature IN ('diagnosis', 'agent', 'triage'));
ALTER TABLE ai_calls ADD COLUMN own_key boolean NOT NULL DEFAULT false;
CREATE INDEX ai_calls_subject ON ai_calls (subject_id) WHERE subject_id IS NOT NULL;

-- Where an incident's agent opens its browser and tries a check: a
-- location the check failed at, else one it runs from.
CREATE FUNCTION incident_agent_location(i incidents) RETURNS uuid LANGUAGE sql STABLE AS $$
  SELECT coalesce(i.failing_locations[1],
                  (SELECT l.location_id FROM check_locations l WHERE l.check_id = i.check_id
                   ORDER BY l.location_id LIMIT 1))
$$;

-- The organization's list of agent runs sits beside its projects, so no
-- project may take its name.
ALTER TABLE projects DROP CONSTRAINT projects_slug_reserved;
ALTER TABLE projects
  ADD CONSTRAINT projects_slug_reserved CHECK (
    slug NOT IN ('settings', 'incidents', 'reports', 'status-pages', 'maintenance', 'projects', 'new', 'account',
                 'admin', 'go', 'checks', 'runs', 'suites', 'sessions', 'drafts', 'agent-runs', 'tunnels',
                 'locations', 'alerts', 'variables', 'usage')
    AND slug !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$');
ALTER TABLE project_slugs DROP CONSTRAINT project_slugs_slug_check;
ALTER TABLE project_slugs
  ADD CONSTRAINT project_slugs_slug_check CHECK (
    slug ~ '^[a-z0-9][a-z0-9-]{0,62}$'
    AND slug NOT IN ('settings', 'incidents', 'reports', 'status-pages', 'maintenance', 'projects', 'new', 'account',
                     'admin', 'go', 'checks', 'runs', 'suites', 'sessions', 'drafts', 'agent-runs', 'tunnels',
                     'locations', 'alerts', 'variables', 'usage')
    AND slug !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$');

-- One-shot drafts are gone: the author agent writes checks.
ALTER TABLE jobs DROP COLUMN draft_id;
DROP TABLE check_drafts;

-- The organization's Anthropic key is sealed with its data key too, so a
-- retired data key stays until the key moves off it.
CREATE OR REPLACE FUNCTION org_key_uses(key uuid) RETURNS bigint LANGUAGE sql STABLE AS $$
  SELECT (SELECT count(*) FROM variables WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM variable_versions WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM browser_files WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM alert_channels WHERE substring(config FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM org_observability WHERE substring(otlp_headers FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM sso_connections WHERE substring(client_secret FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM secret_stores WHERE substring(credential FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM status_subscribers WHERE substring(webhook_url FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM status_subscribers WHERE substring(webhook_secret FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM status_subscribers WHERE substring(token_sealed FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM browser_session_secrets WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM browser_profiles WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM saml_sp_keys WHERE substring(private_key FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM organizations WHERE substring(anthropic_key FROM 2 FOR 16) = uuid_send(key))
$$;
