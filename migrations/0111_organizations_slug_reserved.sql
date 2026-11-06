-- An organization lives at /{slug} in the web app, beside the app's own
-- top-level pages; one named after a page had its home replaced by that
-- page. Existing ones move aside, keeping their name, and the list is held
-- here as `RESERVED_ORG_SLUGS` holds it in api/orgs.rs.
UPDATE organizations o
   SET slug = o.slug || '-' || substr(replace(o.id::text, '-', ''), 1, 8)
 WHERE o.slug IN ('account', 'api', 'assets', 'authorize', 'device', 'docs', 'forgot-password', 'install',
                  'invite', 'login', 'mcp', 'onboarding', 'ping', 'reset-password', 'respond', 'signup',
                  'sockets', 'status', 'trace', 'verify-email');

ALTER TABLE organizations
  ADD CONSTRAINT organizations_slug_reserved CHECK (
    slug NOT IN ('account', 'api', 'assets', 'authorize', 'device', 'docs', 'forgot-password', 'install',
                 'invite', 'login', 'mcp', 'onboarding', 'ping', 'reset-password', 'respond', 'signup',
                 'sockets', 'status', 'trace', 'verify-email'));
