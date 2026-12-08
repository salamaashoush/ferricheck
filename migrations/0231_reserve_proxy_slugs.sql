-- Reserve the `runner`, `scim`, and `tunnel` slugs so organization homes cannot
-- collide with proxied control-plane endpoints (`/runner/*`, `/scim/v2/*`, `/tunnel/*`).

SET LOCAL lock_timeout = '5s';

UPDATE organizations o
   SET slug = o.slug || '-' || substr(replace(o.id::text, '-', ''), 1, 8)
 WHERE o.slug IN ('runner', 'scim', 'tunnel');

ALTER TABLE organizations DROP CONSTRAINT organizations_slug_reserved;
ALTER TABLE organizations
  ADD CONSTRAINT organizations_slug_reserved CHECK (
    slug NOT IN ('account', 'api', 'assets', 'authorize', 'device', 'docs', 'forgot-password', 'install',
                 'invite', 'login', 'mcp', 'network-recovery', 'onboarding', 'orgs', 'ping', 'pricing', 'product',
                 'reset-password', 'respond', 'runner', 'scim', 'self-hosting', 'shared', 'signup', 'site',
                 'sockets', 'status', 'trace', 'tunnel', 'verify-email')) NOT VALID;
