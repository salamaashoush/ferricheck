-- A share link: a run, a suite run, an incident or a session's recording,
-- readable by whoever holds the link's token until it expires or is
-- revoked. The token is kept as its SHA-256 hash; `opens` and
-- `last_opened_at` say whether anyone used it.
CREATE TABLE share_links (
  id              uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id          uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id      uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  kind            text NOT NULL CHECK (kind IN ('run', 'suite_run', 'incident', 'session')),
  object_id       uuid NOT NULL,
  token_hash      bytea NOT NULL UNIQUE,
  created_by      uuid REFERENCES users(id) ON DELETE SET NULL,
  api_key_id      uuid REFERENCES api_keys(id) ON DELETE SET NULL,
  created_by_name text,
  created_at      timestamptz NOT NULL DEFAULT now(),
  expires_at      timestamptz NOT NULL,
  revoked_at      timestamptz,
  revoked_by      text,
  opens           integer NOT NULL DEFAULT 0,
  last_opened_at  timestamptz,
  -- When an open was last written to the audit log: at most once an hour.
  audited_open_at timestamptz
);
CREATE INDEX share_links_project ON share_links (project_id, id DESC);
CREATE INDEX share_links_object ON share_links (object_id);

-- An open is audited as the link's, by no person or key.
ALTER TABLE audit_log DROP CONSTRAINT audit_log_auth_method_check;
ALTER TABLE audit_log ADD CONSTRAINT audit_log_auth_method_check
  CHECK (auth_method IN ('session', 'api_key', 'mcp', 'password', 'github', 'google', 'sso', 'scim', 'system', 'oidc',
                         'link', 'inbound', 'share_link'));

-- The public page of a link lives at /shared/{token}, so no organization
-- may be called that. One already called so moves aside, as in 0111.
UPDATE organizations o
   SET slug = o.slug || '-' || substr(replace(o.id::text, '-', ''), 1, 8)
 WHERE o.slug = 'shared';

ALTER TABLE organizations DROP CONSTRAINT organizations_slug_reserved;

ALTER TABLE organizations
  ADD CONSTRAINT organizations_slug_reserved CHECK (
    slug NOT IN ('account', 'api', 'assets', 'authorize', 'device', 'docs', 'forgot-password', 'install',
                 'invite', 'login', 'mcp', 'onboarding', 'ping', 'pricing', 'product', 'reset-password',
                 'respond', 'self-hosting', 'shared', 'signup', 'site', 'sockets', 'status', 'trace',
                 'verify-email'));
