-- A session's browser is Chromium, Firefox or WebKit. Its job carries the
-- choice in its payload, so it goes to a runner that launches that browser.
ALTER TABLE browser_sessions
  ADD COLUMN browser text NOT NULL DEFAULT 'chromium' CHECK (browser IN ('chromium', 'firefox', 'webkit'));

CREATE OR REPLACE FUNCTION job_browser(kind text, payload jsonb, check_kind text, check_config jsonb) RETURNS text
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT CASE
    WHEN kind = 'session' THEN coalesce(payload->>'browser', 'chromium')
    WHEN kind = 'suite' THEN coalesce(payload->>'browser', 'chromium')
    WHEN kind = 'run' AND check_kind = 'browser' THEN coalesce(check_config->>'browser', 'chromium')
    WHEN kind = 'run' AND check_kind IN ('performance', 'accessibility') THEN 'chromium'
    WHEN kind = 'trial' AND payload->'config'->>'kind' = 'browser'
      THEN coalesce(payload->'config'->'config'->>'browser', 'chromium')
    WHEN kind = 'trial' AND payload->'config'->>'kind' IN ('performance', 'accessibility') THEN 'chromium'
  END
$$;
