-- Each organization's own data key -------------------------------------------------

-- An organization's sealed values (secret variables, browser files, channel
-- settings, OTLP headers, its SSO client secret, a test's own values) are
-- sealed with a data key of its own, kept here wrapped by an operator key
-- (FERRICHECK_SECRET_KEY): wrapped begins with that key's 8-byte id.
-- Rotating the operator key rewraps these rows; rotating an organization's
-- key retires its row and starts another, and the maintenance loop moves
-- its values to the new one before deleting the retired key.
CREATE TABLE org_keys (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id     uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  wrapped    bytea NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  retired_at timestamptz
);
CREATE UNIQUE INDEX org_keys_current ON org_keys (org_id) WHERE retired_at IS NULL;
CREATE INDEX org_keys_retired ON org_keys (retired_at) WHERE retired_at IS NOT NULL;

-- How many values a data key still seals: a value sealed under one begins
-- with 0x01 and the key's id. A retired key is deleted once this is zero.
CREATE FUNCTION org_key_uses(key uuid) RETURNS bigint LANGUAGE sql STABLE AS $$
  SELECT (SELECT count(*) FROM variables WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM variable_versions WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM browser_files WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM alert_channels WHERE substring(config FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM org_observability WHERE substring(otlp_headers FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM sso_connections WHERE substring(client_secret FROM 2 FOR 16) = uuid_send(key))
$$;
