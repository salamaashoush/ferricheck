-- The ferricheck CLI signs in as a client of the server's own, with a
-- loopback redirect on any port (RFC 8252) or the device authorization
-- grant (RFC 8628) where no browser can open.
ALTER TABLE oauth_clients DROP CONSTRAINT oauth_clients_kind_check;
ALTER TABLE oauth_clients ADD CONSTRAINT oauth_clients_kind_check
  CHECK (kind IN ('registered', 'metadata_document', 'first_party'));
INSERT INTO oauth_clients (id, kind, name, redirect_uris, grant_types)
VALUES ('ferricheck-cli', 'first_party', 'ferricheck CLI',
        ARRAY['http://127.0.0.1/callback', 'http://[::1]/callback'],
        ARRAY['authorization_code', 'refresh_token', 'urn:ietf:params:oauth:grant-type:device_code']);

-- A device authorization waits here too: no redirect or PKCE, a user code
-- the person types, the hash of the device code the client polls with, and
-- once approved the grant the next poll redeems.
ALTER TABLE oauth_requests
  ALTER COLUMN redirect_uri DROP NOT NULL,
  ALTER COLUMN code_challenge DROP NOT NULL,
  ADD COLUMN device_name      text,
  ADD COLUMN user_code        text UNIQUE,
  ADD COLUMN device_code_hash bytea UNIQUE,
  ADD COLUMN poll_seconds     integer,
  ADD COLUMN polled_at        timestamptz,
  ADD COLUMN grant_id         uuid REFERENCES oauth_grants(id) ON DELETE CASCADE,
  ADD COLUMN denied_at        timestamptz,
  ADD CONSTRAINT oauth_requests_flow CHECK (
    (redirect_uri IS NOT NULL AND code_challenge IS NOT NULL AND device_code_hash IS NULL)
    OR (redirect_uri IS NULL AND device_code_hash IS NOT NULL AND user_code IS NOT NULL AND poll_seconds IS NOT NULL)
  );

-- A device grant returns nowhere; the name a native client gives its
-- machine tells a person's grants apart ("ferricheck CLI on laptop").
ALTER TABLE oauth_grants
  ALTER COLUMN redirect_uri DROP NOT NULL,
  ADD COLUMN device_name text;

-- A suite listed on a worker, for a client that cannot run ferridriver
-- (an agent that only speaks MCP). Listing loads the specs, so it is
-- customer code, sandboxed where the location requires it.
ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_kind_check CHECK (kind IN ('run', 'trial', 'session', 'suite', 'listing'));

CREATE OR REPLACE FUNCTION job_runs_customer_code(kind text, browser text) RETURNS boolean
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT kind IN ('suite', 'session', 'recording', 'listing')
      OR (kind IN ('run', 'trial') AND browser IS NOT NULL)
$$;
