-- A recording's spec is written in one of the two script styles a browser
-- check takes. Every recording before this wrote a test file.
ALTER TABLE browser_sessions
  ADD COLUMN script_style text NOT NULL DEFAULT 'test' CHECK (script_style IN ('test', 'script'));
