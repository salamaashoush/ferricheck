-- Enable Wave 2 & 3 check kinds (audit, heap, mcp, llm, webmcp) and route
-- browser-backed kinds (audit, heap, webmcp) to Chromium runners.
ALTER TABLE checks DROP CONSTRAINT checks_kind_check;
ALTER TABLE checks ADD CONSTRAINT checks_kind_check
  CHECK (kind IN (
    'http', 'tcp', 'browser', 'performance', 'heartbeat',
    'dns', 'ssl', 'multistep', 'accessibility',
    'audit', 'heap', 'mcp', 'llm', 'webmcp'
  ));

CREATE OR REPLACE FUNCTION job_browser(kind text, payload jsonb, check_kind text, check_config jsonb) RETURNS text
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT CASE
    WHEN kind = 'session' THEN coalesce(payload->>'browser', 'chromium')
    WHEN kind = 'suite' THEN coalesce(payload->>'browser', 'chromium')
    WHEN kind = 'run' AND check_kind = 'browser' THEN coalesce(check_config->>'browser', 'chromium')
    WHEN kind = 'run' AND check_kind IN ('performance', 'accessibility', 'audit', 'heap', 'webmcp') THEN 'chromium'
    WHEN kind = 'trial' AND payload->'config'->>'kind' = 'browser'
      THEN coalesce(payload->'config'->'config'->>'browser', 'chromium')
    WHEN kind = 'trial' AND payload->'config'->>'kind' IN ('performance', 'accessibility', 'audit', 'heap', 'webmcp') THEN 'chromium'
  END
$$;
