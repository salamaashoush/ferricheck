-- A browser profile: a project's named storage state (cookies and each
-- origin's storage) that a session starts from and, unless it was opened
-- read-only, writes back when it ends, so an agent stays signed in from one
-- session to the next. Sealed with the organization's data key; empty until
-- a session first saves it. `writer_session_id` is the one session that
-- may write it back: a second session is refused it while that one is
-- open, or opened read-only.
CREATE TABLE browser_profiles (
  id                 uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id             uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id         uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  name               text NOT NULL,
  ciphertext         bytea,
  size               integer NOT NULL DEFAULT 0 CHECK (size >= 0),
  summary            jsonb NOT NULL DEFAULT '{}',
  writer_session_id  uuid REFERENCES browser_sessions(id) ON DELETE SET NULL,
  last_session_id    uuid REFERENCES browser_sessions(id) ON DELETE SET NULL,
  created_by         uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at         timestamptz NOT NULL DEFAULT now(),
  updated_at         timestamptz NOT NULL DEFAULT now(),
  saved_at           timestamptz,
  last_used_at       timestamptz,
  UNIQUE (project_id, name)
);
CREATE INDEX browser_profiles_org ON browser_profiles (org_id);
CREATE INDEX browser_profiles_writer ON browser_profiles (writer_session_id) WHERE writer_session_id IS NOT NULL;

-- What a session started from and leaves through. `proxy` names the
-- customer's proxy (`server`, and `credentials`, the name of a secret
-- variable holding user:password); the value is read only into the job.
ALTER TABLE browser_sessions
  ADD COLUMN profile_id uuid REFERENCES browser_profiles(id) ON DELETE SET NULL,
  ADD COLUMN profile_name text,
  ADD COLUMN profile_write boolean NOT NULL DEFAULT false,
  ADD COLUMN proxy jsonb;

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
$$;
