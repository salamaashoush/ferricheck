-- A link to acknowledge or resolve an incident from where its page
-- arrived. One sent to a person acts as them without a session; one in a
-- chat message names nobody, so whoever opens it signs in. Stored hashed;
-- it stops working once the incident is resolved or the link expires.
CREATE TABLE respond_tokens (
  token_hash  bytea PRIMARY KEY,
  incident_id uuid NOT NULL REFERENCES incidents(id) ON DELETE CASCADE,
  user_id     uuid REFERENCES users(id) ON DELETE CASCADE,
  created_at  timestamptz NOT NULL DEFAULT now(),
  expires_at  timestamptz NOT NULL
);
CREATE INDEX respond_tokens_incident ON respond_tokens (incident_id);
CREATE INDEX respond_tokens_expires ON respond_tokens (expires_at);

-- When an incident tool last sent an acknowledgement or resolution back.
ALTER TABLE alert_channels ADD COLUMN inbound_at timestamptz;

-- `link`: someone acting through a respond link; `inbound`: an incident
-- tool sending back what happened there.
ALTER TABLE audit_log DROP CONSTRAINT audit_log_auth_method_check;
ALTER TABLE audit_log ADD CONSTRAINT audit_log_auth_method_check
  CHECK (auth_method IN ('session', 'api_key', 'mcp', 'password', 'github', 'google', 'sso', 'scim', 'system', 'oidc',
                         'link', 'inbound'));
