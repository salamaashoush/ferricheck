-- Requests sent with an `Idempotency-Key`, so a client that retries after a
-- timeout gets the first answer back instead of running the work twice.
-- Keys belong to one credential in one organization: an API key, or a user
-- for requests made with a session.
CREATE TABLE idempotency_keys (
  org_id uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  principal uuid NOT NULL,
  key text NOT NULL,
  -- SHA-256 of the method, path and body, so the key cannot be reused for a
  -- different request.
  fingerprint bytea NOT NULL,
  -- Null while the first request is still running.
  status smallint,
  content_type text,
  body bytea,
  -- How long a request in flight holds the key; a replica that died
  -- mid-request leaves a lease the next attempt takes over.
  locked_until timestamptz,
  created_at timestamptz NOT NULL DEFAULT now(),
  expires_at timestamptz NOT NULL,
  PRIMARY KEY (org_id, principal, key)
);

CREATE INDEX idempotency_keys_expiry ON idempotency_keys (expires_at);
