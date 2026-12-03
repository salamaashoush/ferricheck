-- BDD Gherkin (.feature) is a third script style alongside test files and plain scripts.
ALTER TABLE browser_sessions DROP CONSTRAINT browser_sessions_script_style_check;
ALTER TABLE browser_sessions ADD CONSTRAINT browser_sessions_script_style_check
  CHECK (script_style IN ('test', 'script', 'bdd'));
