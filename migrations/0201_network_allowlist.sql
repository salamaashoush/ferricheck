-- Network allowlist ------------------------------------------------------------

-- Altering tables that hold rows takes ACCESS EXCLUSIVE for a moment; a
-- transaction holding them open makes this migration fail after five
-- seconds rather than queue every writer behind it. Run it again later.
SET LOCAL lock_timeout = '5s';

-- The address ranges members, keys, agents and SCIM may reach an
-- organization from. No rows: every address. Runners, tunnels, public
-- status pages and inbound webhooks are not member access and never read it.
CREATE TABLE org_networks (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id     uuid NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
  cidr       cidr NOT NULL,
  note       text NOT NULL DEFAULT '' CHECK (length(note) <= 200),
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE (org_id, cidr)
);

-- Whether `org` admits a request from `ip`: it has no allowlist, or the
-- address is in one of its ranges. An unknown address is admitted only
-- where there is no list.
CREATE FUNCTION org_network_admits(org uuid, ip inet) RETURNS boolean
LANGUAGE sql STABLE AS $$
  SELECT NOT EXISTS (SELECT 1 FROM org_networks WHERE org_id = org)
      OR (ip IS NOT NULL AND EXISTS (SELECT 1 FROM org_networks WHERE org_id = org AND ip <<= cidr))
$$;

-- An owner's way back in when the list shuts them out: a single-use code,
-- kept as its hash, shown once to the owner who asked for it.
CREATE TABLE network_recovery_codes (
  org_id     uuid PRIMARY KEY REFERENCES organizations (id) ON DELETE CASCADE,
  code_hash  bytea NOT NULL,
  issued_to  uuid REFERENCES users (id) ON DELETE SET NULL,
  created_at timestamptz NOT NULL DEFAULT now()
);

-- What redeeming the code gives: one owner's session, for a quarter of an
-- hour, the allowlist's own routes and nothing else of the organization.
CREATE TABLE network_recovery_passes (
  session_id uuid NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
  org_id     uuid NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
  expires_at timestamptz NOT NULL,
  PRIMARY KEY (session_id, org_id)
);

-- Refusals past the organization's hourly budget are not written one by
-- one: each hour's are counted here, and maintenance writes one entry for
-- them once the hour is over, so a flood still shows in the log.
CREATE TABLE network_refusals_suppressed (
  org_id   uuid NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
  hour     timestamptz NOT NULL,
  refusals integer NOT NULL,
  PRIMARY KEY (org_id, hour)
);

-- Owners are told by email when the recovery code is used. Checks on
-- tables that hold rows already are added NOT VALID and validated in 0204.
ALTER TABLE mail_outbox DROP CONSTRAINT mail_outbox_kind_check;
ALTER TABLE mail_outbox
  ADD CONSTRAINT mail_outbox_kind_check CHECK (kind IN ('verify', 'invitation', 'reset', 'digest', 'billing', 'security'))
  NOT VALID;

-- An owner the allowlist shuts out redeems the recovery code at
-- /network-recovery, so no organization may be called that. One already
-- called so moves aside, as in 0111.
UPDATE organizations o
   SET slug = o.slug || '-' || substr(replace(o.id::text, '-', ''), 1, 8)
 WHERE o.slug = 'network-recovery';

ALTER TABLE organizations DROP CONSTRAINT organizations_slug_reserved;
ALTER TABLE organizations
  ADD CONSTRAINT organizations_slug_reserved CHECK (
    slug NOT IN ('account', 'api', 'assets', 'authorize', 'device', 'docs', 'forgot-password', 'install',
                 'invite', 'login', 'mcp', 'network-recovery', 'onboarding', 'ping', 'pricing', 'product',
                 'reset-password', 'respond', 'self-hosting', 'shared', 'signup', 'site', 'sockets', 'status',
                 'trace', 'verify-email')) NOT VALID;
