ALTER TABLE browser_sessions
  ADD COLUMN extra_headers jsonb NOT NULL DEFAULT '[]'::jsonb;
