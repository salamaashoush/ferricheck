-- The public site's pages and its static files sit at the web app's top
-- level too. An organization already holding one of their names moves
-- aside as in 0111, keeping its name, rather than this migration failing on
-- it; `RESERVED_ORG_SLUGS` in api/orgs.rs holds the same list.
UPDATE organizations o
   SET slug = o.slug || '-' || substr(replace(o.id::text, '-', ''), 1, 8)
 WHERE o.slug IN ('pricing', 'product', 'self-hosting', 'site');

ALTER TABLE organizations DROP CONSTRAINT organizations_slug_reserved;

ALTER TABLE organizations
  ADD CONSTRAINT organizations_slug_reserved CHECK (
    slug NOT IN ('account', 'api', 'assets', 'authorize', 'device', 'docs', 'forgot-password', 'install',
                 'invite', 'login', 'mcp', 'onboarding', 'ping', 'pricing', 'product', 'reset-password',
                 'respond', 'self-hosting', 'signup', 'site', 'sockets', 'status', 'trace', 'verify-email'));
