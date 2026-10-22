-- Recordings become sessions: a browser kept on a runner for someone
-- elsewhere to drive, through ferridriver's session protocol (the live view
-- and the recorder, as recordings were), a CDP endpoint, or ferridriver's
-- MCP server. A recording is a ferridriver session with the recorder on.
-- `sessions` already holds people's sign-ins, hence browser_sessions.
ALTER TABLE recordings RENAME TO browser_sessions;
ALTER INDEX recordings_pkey RENAME TO browser_sessions_pkey;
ALTER INDEX recordings_org RENAME TO browser_sessions_org;
ALTER INDEX recordings_ended RENAME TO browser_sessions_ended;

ALTER TABLE browser_sessions DROP CONSTRAINT recordings_status_check;
UPDATE browser_sessions SET status = 'active' WHERE status = 'recording';
ALTER TABLE browser_sessions ADD CONSTRAINT browser_sessions_status_check
  CHECK (status IN ('queued', 'starting', 'active', 'finished', 'failed', 'cancelled'));

-- kind is the endpoint the session offers. recorder runs ferridriver's
-- recorder over the page; every session before this was a recording.
-- Who started it: created_by for a person (or an agent acting as one),
-- api_key_id for a key; started_via is how they authenticated and client
-- what they used (the MCP client's name, a user agent), for the sessions
-- page. touched_at is the last time someone asked to keep it alive.
ALTER TABLE browser_sessions
  ADD COLUMN kind text NOT NULL DEFAULT 'ferridriver' CHECK (kind IN ('ferridriver', 'cdp', 'mcp')),
  ADD COLUMN recorder boolean NOT NULL DEFAULT false,
  ADD COLUMN name text,
  ADD COLUMN api_key_id uuid REFERENCES api_keys(id) ON DELETE SET NULL,
  ADD COLUMN agent_grant_id uuid REFERENCES oauth_grants(id) ON DELETE SET NULL,
  ADD COLUMN started_via text NOT NULL DEFAULT 'session',
  ADD COLUMN client text,
  ADD COLUMN touched_at timestamptz,
  ALTER COLUMN url DROP NOT NULL;
UPDATE browser_sessions SET recorder = true;
ALTER TABLE browser_sessions ADD CONSTRAINT browser_sessions_recorder_kind CHECK (NOT recorder OR kind = 'ferridriver');
CREATE INDEX browser_sessions_open ON browser_sessions (org_id) WHERE status IN ('queued', 'starting', 'active');

ALTER TABLE jobs RENAME COLUMN recording_id TO browser_session_id;
ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check;
UPDATE jobs SET kind = 'session' WHERE kind = 'recording';
ALTER TABLE jobs ADD CONSTRAINT jobs_kind_check CHECK (kind IN ('run', 'trial', 'explore', 'session', 'suite'));
CREATE INDEX jobs_browser_session ON jobs (browser_session_id) WHERE browser_session_id IS NOT NULL;

CREATE OR REPLACE FUNCTION job_browser(kind text, payload jsonb, check_kind text, check_config jsonb) RETURNS text
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT CASE
    WHEN kind = 'explore' THEN coalesce(payload->>'browser', 'chromium')
    WHEN kind = 'session' THEN 'chromium'
    WHEN kind = 'suite' THEN coalesce(payload->>'browser', 'chromium')
    WHEN kind = 'run' AND check_kind = 'browser' THEN coalesce(check_config->>'browser', 'chromium')
    WHEN kind = 'run' AND check_kind IN ('performance', 'accessibility') THEN 'chromium'
    WHEN kind = 'trial' AND payload->'config'->>'kind' = 'browser'
      THEN coalesce(payload->'config'->'config'->>'browser', 'chromium')
    WHEN kind = 'trial' AND payload->'config'->>'kind' IN ('performance', 'accessibility') THEN 'chromium'
  END
$$;

-- The credential a connect URL carries, for clients that cannot send a
-- header (connectOverCDP, a ferridriver connectUrl): one session, one
-- endpoint, a short life, stored hashed.
CREATE TABLE browser_session_tokens (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  session_id  uuid NOT NULL REFERENCES browser_sessions(id) ON DELETE CASCADE,
  endpoint    text NOT NULL CHECK (endpoint IN ('cdp', 'mcp')),
  token_hash  bytea NOT NULL UNIQUE,
  expires_at  timestamptz NOT NULL,
  created_by  uuid REFERENCES users(id) ON DELETE SET NULL,
  api_key_id  uuid REFERENCES api_keys(id) ON DELETE SET NULL,
  created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX browser_session_tokens_session ON browser_session_tokens (session_id);
CREATE INDEX browser_session_tokens_expires ON browser_session_tokens (expires_at);
