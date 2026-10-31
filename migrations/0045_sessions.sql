-- Browser sessions become reviewable and shared deliberately: who opened
-- one and why (labels), what it starts from (a browser file), who drives
-- it now, who is connected, how long it has left, and what it showed and
-- logged once it ended. Recordings stay sessions with the recorder on;
-- AI drafts explore through a session of their own, so the separate
-- explore job is gone.

ALTER TABLE browser_sessions
  -- The caller's own key=value pairs (`ci_run=1234`), at most 16.
  ADD COLUMN labels jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(labels) = 'object'),
  -- Keep a replay: frames, the pages it visited, console and network.
  ADD COLUMN record boolean NOT NULL DEFAULT true,
  -- The storage state it started from, by name as it was then.
  ADD COLUMN browser_file_id uuid REFERENCES browser_files(id) ON DELETE SET NULL,
  ADD COLUMN browser_file_name text,
  -- The one person whose input the live view takes.
  ADD COLUMN driver_id uuid REFERENCES users(id) ON DELETE SET NULL,
  ADD COLUMN driver_since timestamptz,
  -- What the replica holding the session counts: viewers, CDP and MCP
  -- clients connected now.
  ADD COLUMN clients jsonb NOT NULL DEFAULT '{}',
  -- When the runner will end it idle unless something happens, as it last
  -- reported; NULL while a client keeps it busy or before it started.
  ADD COLUMN idle_at timestamptz,
  -- An agent asked for a person: what to do, who asked, since when.
  ADD COLUMN human_request jsonb,
  -- Who asked it to end, as they were named then.
  ADD COLUMN stopped_by text,
  -- A request to save the browser's storage state as a browser file, until
  -- the runner answers it.
  ADD COLUMN state_request jsonb,
  -- The evidence kept once it ended: the artifacts and what they hold.
  ADD COLUMN evidence jsonb;
CREATE INDEX browser_sessions_project ON browser_sessions (project_id, id DESC);
CREATE INDEX browser_sessions_labels ON browser_sessions USING gin (labels jsonb_path_ops);

-- What happened to a session beside its pages: control taken and
-- released, extensions, a person asked for and answering, a saved state,
-- how it ended. Deleted with it.
CREATE TABLE browser_session_events (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  session_id  uuid NOT NULL REFERENCES browser_sessions(id) ON DELETE CASCADE,
  at          timestamptz NOT NULL DEFAULT now(),
  kind        text NOT NULL,
  actor_id    uuid,
  actor_name  text,
  data        jsonb NOT NULL DEFAULT '{}'
);
CREATE INDEX browser_session_events_session ON browser_session_events (session_id, id);

-- A draft explores its page through a session, so it has a live view while
-- it does and a replay after. The latest exploration's session.
ALTER TABLE check_drafts
  ADD COLUMN session_id uuid REFERENCES browser_sessions(id) ON DELETE SET NULL;
CREATE INDEX check_drafts_session ON check_drafts (session_id) WHERE session_id IS NOT NULL;

-- Teams that drive pages with personal data keep no replays.
ALTER TABLE organizations ADD COLUMN session_replays boolean;

DELETE FROM jobs WHERE kind = 'explore';
ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_kind_check CHECK (kind IN ('run', 'trial', 'session', 'suite'));

CREATE OR REPLACE FUNCTION job_browser(kind text, payload jsonb, check_kind text, check_config jsonb) RETURNS text
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT CASE
    WHEN kind = 'session' THEN 'chromium'
    WHEN kind = 'suite' THEN coalesce(payload->>'browser', 'chromium')
    WHEN kind = 'run' AND check_kind = 'browser' THEN coalesce(check_config->>'browser', 'chromium')
    WHEN kind = 'run' AND check_kind IN ('performance', 'accessibility') THEN 'chromium'
    WHEN kind = 'trial' AND payload->'config'->>'kind' = 'browser'
      THEN coalesce(payload->'config'->'config'->>'browser', 'chromium')
    WHEN kind = 'trial' AND payload->'config'->>'kind' IN ('performance', 'accessibility') THEN 'chromium'
  END
$$;

CREATE OR REPLACE FUNCTION job_runs_customer_code(kind text, browser text) RETURNS boolean
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT kind IN ('suite', 'session', 'recording')
      OR (kind IN ('run', 'trial') AND browser IS NOT NULL)
$$;
