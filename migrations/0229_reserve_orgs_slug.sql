-- Reserve the `orgs` slug so organization homes cannot collide with public
-- `/orgs/{org}/projects/{project}/.well-known/http-message-signatures-directory`
-- routes.

SET LOCAL lock_timeout = '5s';

UPDATE organizations o
   SET slug = o.slug || '-' || substr(replace(o.id::text, '-', ''), 1, 8)
 WHERE o.slug = 'orgs';

ALTER TABLE organizations DROP CONSTRAINT organizations_slug_reserved;
ALTER TABLE organizations
  ADD CONSTRAINT organizations_slug_reserved CHECK (
    slug NOT IN ('account', 'api', 'assets', 'authorize', 'device', 'docs', 'forgot-password', 'install',
                 'invite', 'login', 'mcp', 'network-recovery', 'onboarding', 'orgs', 'ping', 'pricing', 'product',
                 'reset-password', 'respond', 'self-hosting', 'shared', 'signup', 'site', 'sockets', 'status',
                 'trace', 'verify-email')) NOT VALID;
