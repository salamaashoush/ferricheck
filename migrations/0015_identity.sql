-- Project-scoped access --------------------------------------------------------

-- Lets rows that name a project prove it belongs to their organization.
ALTER TABLE projects ADD CONSTRAINT projects_org_id_id_key UNIQUE (org_id, id);

-- A restricted membership reaches only the projects listed for it in
-- member_projects, each with its own role; its organization role then
-- governs nothing beyond reading organization-wide settings. The flag, not
-- the presence of rows, marks the restriction, so deleting a member's last
-- project leaves them with no projects rather than with all of them.
-- suspended_at is SCIM's `active: false`: the membership stays, the access
-- goes.
ALTER TABLE memberships
  ADD COLUMN restricted boolean NOT NULL DEFAULT false,
  ADD COLUMN suspended_at timestamptz,
  ADD COLUMN scim_external_id text,
  ADD CONSTRAINT memberships_restricted_role CHECK (NOT restricted OR role IN ('member', 'viewer'));

CREATE TABLE member_projects (
  org_id     uuid NOT NULL,
  user_id    uuid NOT NULL,
  project_id uuid NOT NULL,
  role       text NOT NULL CHECK (role IN ('admin', 'member', 'viewer')),
  PRIMARY KEY (org_id, user_id, project_id),
  FOREIGN KEY (org_id, user_id) REFERENCES memberships (org_id, user_id) ON DELETE CASCADE,
  FOREIGN KEY (org_id, project_id) REFERENCES projects (org_id, id) ON DELETE CASCADE
);

-- scopes NULL: the key predates scopes and holds every scope its role
-- implies. project_ids NULL: every project; an id whose project was deleted
-- simply matches nothing.
ALTER TABLE api_keys
  ADD COLUMN scopes text[],
  ADD COLUMN project_ids uuid[];

-- Multi-factor authentication ----------------------------------------------------

-- totp_secret is sealed. Set without totp_enabled_at it is an enrollment
-- not yet confirmed. totp_last_step is the last time step a code was
-- accepted for, so a code cannot be used twice inside its window.
ALTER TABLE users
  ADD COLUMN totp_secret bytea,
  ADD COLUMN totp_enabled_at timestamptz,
  ADD COLUMN totp_last_step bigint;

CREATE TABLE recovery_codes (
  user_id   uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  code_hash bytea NOT NULL,
  used_at   timestamptz,
  PRIMARY KEY (user_id, code_hash)
);

-- A password or provider sign-in that still owes a second factor.
CREATE TABLE mfa_challenges (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  user_id    uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  token_hash bytea NOT NULL UNIQUE,
  method     text NOT NULL CHECK (method IN ('password', 'oauth')),
  redirect   text NOT NULL DEFAULT '/',
  attempts   smallint NOT NULL DEFAULT 0,
  expires_at timestamptz NOT NULL
);
CREATE INDEX mfa_challenges_expiry ON mfa_challenges (expires_at);

-- How a session was started; an SSO session names the organization whose
-- identity provider vouched for it.
ALTER TABLE sessions
  ADD COLUMN method text NOT NULL DEFAULT 'password' CHECK (method IN ('password', 'oauth', 'sso')),
  ADD COLUMN sso_org_id uuid REFERENCES organizations(id) ON DELETE SET NULL;

ALTER TABLE organizations ADD COLUMN require_mfa boolean NOT NULL DEFAULT false;

-- Single sign-on -------------------------------------------------------------------

-- One OpenID Connect provider per organization. client_secret is sealed.
CREATE TABLE sso_connections (
  org_id        uuid PRIMARY KEY REFERENCES organizations(id) ON DELETE CASCADE,
  issuer        text NOT NULL,
  client_id     text NOT NULL,
  client_secret bytea NOT NULL,
  enabled       boolean NOT NULL DEFAULT false,
  require_sso   boolean NOT NULL DEFAULT false,
  jit           boolean NOT NULL DEFAULT true,
  default_role  text NOT NULL DEFAULT 'member' CHECK (default_role IN ('admin', 'member', 'viewer')),
  groups_claim  text NOT NULL DEFAULT 'groups',
  created_at    timestamptz NOT NULL DEFAULT now(),
  updated_at    timestamptz NOT NULL DEFAULT now()
);

-- Email domains an organization claims. Any number may claim a domain; only
-- one can prove it, and only a proven domain routes sign-in, enforces SSO or
-- accepts provisioned accounts.
CREATE TABLE org_domains (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id      uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  domain      citext NOT NULL CHECK (domain ~ '^([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}$'),
  token       text NOT NULL,
  verified_at timestamptz,
  created_at  timestamptz NOT NULL DEFAULT now(),
  UNIQUE (org_id, domain)
);
CREATE UNIQUE INDEX org_domains_verified ON org_domains (domain) WHERE verified_at IS NOT NULL;

-- Identity-provider groups (an OIDC groups claim or a SCIM group's display
-- name) and the role they grant: in the organization, or in one project.
CREATE TABLE group_roles (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id     uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  group_name text NOT NULL CHECK (length(group_name) BETWEEN 1 AND 256),
  role       text NOT NULL CHECK (role IN ('admin', 'member', 'viewer')),
  project_id uuid,
  FOREIGN KEY (org_id, project_id) REFERENCES projects (org_id, id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX group_roles_unique
  ON group_roles (org_id, group_name, coalesce(project_id, '00000000-0000-0000-0000-000000000000'::uuid));

-- An account at an organization's identity provider, by its subject.
CREATE TABLE sso_identities (
  org_id        uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  subject       text NOT NULL,
  user_id       uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  email         citext NOT NULL,
  groups        text[] NOT NULL DEFAULT '{}',
  created_at    timestamptz NOT NULL DEFAULT now(),
  last_login_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (org_id, subject)
);
CREATE INDEX sso_identities_user ON sso_identities (user_id);

-- A sign-in in flight: single use, bound to the browser that started it by
-- the hash of a value only its cookie holds.
CREATE TABLE sso_logins (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id       uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  state_hash   bytea NOT NULL UNIQUE,
  browser_hash bytea NOT NULL,
  nonce        text NOT NULL,
  verifier     text NOT NULL,
  redirect     text NOT NULL,
  expires_at   timestamptz NOT NULL,
  used_at      timestamptz
);
CREATE INDEX sso_logins_expiry ON sso_logins (expires_at);

-- SCIM provisioning ------------------------------------------------------------------

CREATE TABLE scim_tokens (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id       uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  name         text NOT NULL,
  prefix       text NOT NULL,
  token_hash   bytea NOT NULL UNIQUE,
  created_by   uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at   timestamptz NOT NULL DEFAULT now(),
  last_used_at timestamptz,
  revoked_at   timestamptz
);
CREATE INDEX scim_tokens_org ON scim_tokens (org_id);

CREATE TABLE scim_groups (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id       uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  display_name text NOT NULL CHECK (length(display_name) BETWEEN 1 AND 256),
  external_id  text,
  created_at   timestamptz NOT NULL DEFAULT now(),
  updated_at   timestamptz NOT NULL DEFAULT now(),
  UNIQUE (org_id, display_name)
);

CREATE TABLE scim_group_members (
  group_id uuid NOT NULL REFERENCES scim_groups(id) ON DELETE CASCADE,
  user_id  uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  PRIMARY KEY (group_id, user_id)
);
CREATE INDEX scim_group_members_user ON scim_group_members (user_id);
