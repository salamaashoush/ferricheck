-- Reserve legal and trust-center slugs (`dpa`, `legal`, `privacy`, `security`,
-- `terms`) so organization homes cannot collide with public SaaS legal pages.

SET LOCAL lock_timeout = '5s';

UPDATE organizations o
   SET slug = o.slug || '-' || substr(replace(o.id::text, '-', ''), 1, 8)
 WHERE o.slug IN ('dpa', 'legal', 'privacy', 'security', 'terms');

ALTER TABLE organizations DROP CONSTRAINT organizations_slug_reserved;
ALTER TABLE organizations
  ADD CONSTRAINT organizations_slug_reserved CHECK (
    slug NOT IN ('account', 'api', 'assets', 'authorize', 'device', 'docs', 'dpa', 'forgot-password', 'install',
                 'invite', 'legal', 'login', 'mcp', 'network-recovery', 'onboarding', 'orgs', 'ping', 'pricing',
                 'privacy', 'product', 'reset-password', 'respond', 'runner', 'scim', 'security', 'self-hosting',
                 'shared', 'signup', 'site', 'sockets', 'status', 'terms', 'trace', 'tunnel', 'verify-email')) NOT VALID;
ALTER TABLE organizations VALIDATE CONSTRAINT organizations_slug_reserved;
