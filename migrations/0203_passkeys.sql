-- Passkeys -------------------------------------------------------------------------

-- Altering tables that hold rows takes ACCESS EXCLUSIVE for a moment; a
-- transaction holding them open makes this migration fail after five
-- seconds rather than queue every writer behind it. Run it again later.
SET LOCAL lock_timeout = '5s';

-- WebAuthn credentials, each requiring user verification, so one is both
-- factors at once: signing in with it, or answering a password sign-in's
-- challenge with it, presents a second factor. The key (`static_state`)
-- never changes; its counter and flags (`dynamic_state`) move on with each
-- use, in the library's own encoding.
CREATE TABLE passkeys (
  id            uuid PRIMARY KEY DEFAULT uuidv7(),
  user_id       uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  name          text NOT NULL CHECK (length(name) BETWEEN 1 AND 80),
  credential_id bytea NOT NULL,
  transports    smallint NOT NULL,
  static_state  bytea NOT NULL,
  dynamic_state bytea NOT NULL,
  created_at    timestamptz NOT NULL DEFAULT now(),
  last_used_at  timestamptz,
  CONSTRAINT passkeys_credential UNIQUE (credential_id)
);
CREATE INDEX passkeys_user ON passkeys (user_id);

-- A registration or sign-in in flight: the library's state, which must stay
-- on the server, single use, five minutes. A sign-in's is named by the
-- hash of a value only its cookie holds; a registration's, and a
-- verification proving the person before a factor is removed, belong to
-- the account starting it.
CREATE TABLE passkey_ceremonies (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  kind       text NOT NULL CHECK (kind IN ('register', 'sign_in', 'second_factor', 'verify')),
  user_id    uuid REFERENCES users (id) ON DELETE CASCADE,
  token_hash bytea UNIQUE,
  state      bytea NOT NULL,
  expires_at timestamptz NOT NULL
);
CREATE INDEX passkey_ceremonies_expiry ON passkey_ceremonies (expires_at);

-- Checks on tables that hold rows already are added NOT VALID and
-- validated in 0204.
ALTER TABLE sessions DROP CONSTRAINT sessions_method_check;
ALTER TABLE sessions ADD CONSTRAINT sessions_method_check CHECK (method IN ('password', 'oauth', 'sso', 'passkey'))
  NOT VALID;

ALTER TABLE audit_log DROP CONSTRAINT audit_log_auth_method_check;
ALTER TABLE audit_log ADD CONSTRAINT audit_log_auth_method_check CHECK (auth_method IN (
  'session', 'api_key', 'mcp', 'password', 'github', 'google', 'sso', 'scim', 'system', 'oidc', 'link', 'inbound',
  'share_link', 'phone', 'agent', 'passkey')) NOT VALID;
