-- ferricheck as the OAuth 2.1 authorization server for its own MCP endpoint:
-- an agent's client asks a person for access, the person picks one
-- organization and the scopes, and the client gets short-lived access
-- tokens bound to `/mcp` and a refresh token that rotates on every use.

-- A client is registered dynamically (RFC 7591) or named by the HTTPS URL
-- of its metadata document; a document's copy is kept here and fetched
-- again once `refresh_at` passes.
CREATE TABLE oauth_clients (
  id            text PRIMARY KEY,
  kind          text NOT NULL CHECK (kind IN ('registered', 'metadata_document')),
  name          text NOT NULL,
  uri           text,
  redirect_uris text[] NOT NULL,
  grant_types   text[] NOT NULL,
  -- Registered clients that authenticate at the token endpoint.
  secret_hash   bytea,
  created_at    timestamptz NOT NULL DEFAULT now(),
  refresh_at    timestamptz
);
CREATE INDEX oauth_clients_registered ON oauth_clients (created_at) WHERE kind = 'registered';

-- An authorization request waiting for the person's answer.
CREATE TABLE oauth_requests (
  id             uuid PRIMARY KEY DEFAULT uuidv7(),
  client_id      text NOT NULL REFERENCES oauth_clients(id) ON DELETE CASCADE,
  redirect_uri   text NOT NULL,
  state          text,
  code_challenge text NOT NULL,
  scopes         text[] NOT NULL,
  resource       text NOT NULL,
  expires_at     timestamptz NOT NULL
);
CREATE INDEX oauth_requests_expiry ON oauth_requests (expires_at);

-- A connected agent: what a person let a client do in one organization.
-- Leaving the organization takes the grant with the membership.
CREATE TABLE oauth_grants (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id       uuid NOT NULL,
  user_id      uuid NOT NULL,
  client_id    text NOT NULL REFERENCES oauth_clients(id),
  client_name  text NOT NULL,
  redirect_uri text NOT NULL,
  scopes       text[] NOT NULL,
  resource     text NOT NULL,
  -- The organization whose identity provider signed in the session that
  -- consented, which vouches for its second factor as it does for sessions.
  sso_org_id   uuid REFERENCES organizations(id) ON DELETE SET NULL,
  created_at   timestamptz NOT NULL DEFAULT now(),
  last_used_at timestamptz,
  revoked_at   timestamptz,
  FOREIGN KEY (org_id, user_id) REFERENCES memberships (org_id, user_id) ON DELETE CASCADE
);
CREATE INDEX oauth_grants_org ON oauth_grants (org_id, id DESC) WHERE revoked_at IS NULL;
CREATE INDEX oauth_grants_user ON oauth_grants (user_id) WHERE revoked_at IS NULL;
CREATE INDEX oauth_grants_client ON oauth_grants (client_id);

-- Authorization codes: single use, a minute. A code presented twice
-- revokes its grant, since one of the two presenters stole it.
CREATE TABLE oauth_codes (
  code_hash      bytea PRIMARY KEY,
  grant_id       uuid NOT NULL REFERENCES oauth_grants(id) ON DELETE CASCADE,
  code_challenge text NOT NULL,
  redirect_uri   text NOT NULL,
  expires_at     timestamptz NOT NULL,
  used_at        timestamptz
);
CREATE INDEX oauth_codes_grant ON oauth_codes (grant_id);

-- Access and refresh tokens, stored as SHA-256 hashes. A refresh token is
-- exchanged once (`rotated_at`); presenting it again revokes the grant.
CREATE TABLE oauth_tokens (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  grant_id   uuid NOT NULL REFERENCES oauth_grants(id) ON DELETE CASCADE,
  kind       text NOT NULL CHECK (kind IN ('access', 'refresh')),
  token_hash bytea NOT NULL UNIQUE,
  scopes     text[] NOT NULL,
  expires_at timestamptz NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  rotated_at timestamptz,
  revoked_at timestamptz
);
CREATE INDEX oauth_tokens_grant ON oauth_tokens (grant_id);
CREATE INDEX oauth_tokens_expiry ON oauth_tokens (expires_at);
