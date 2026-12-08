-- Browser session navigation egress policy and WebMCP feature flag.
SET LOCAL lock_timeout = '5s';

ALTER TABLE browser_sessions
  ADD COLUMN IF NOT EXISTS navigation_policy jsonb,
  ADD COLUMN IF NOT EXISTS enable_webmcp boolean NOT NULL DEFAULT false;
