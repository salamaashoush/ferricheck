-- Lightpanda is a fourth browser engine alongside Chromium, Firefox and WebKit.
ALTER TABLE jobs DROP CONSTRAINT jobs_browser_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_browser_check
  CHECK (browser IN ('chromium', 'firefox', 'webkit', 'lightpanda'));

ALTER TABLE suite_runs DROP CONSTRAINT suite_runs_browser_check;
ALTER TABLE suite_runs ADD CONSTRAINT suite_runs_browser_check
  CHECK (browser IN ('chromium', 'firefox', 'webkit', 'lightpanda'));

ALTER TABLE visual_baselines DROP CONSTRAINT visual_baselines_browser_check;
ALTER TABLE visual_baselines ADD CONSTRAINT visual_baselines_browser_check
  CHECK (browser IN ('chromium', 'firefox', 'webkit', 'lightpanda'));

ALTER TABLE browser_sessions DROP CONSTRAINT browser_sessions_browser_check;
ALTER TABLE browser_sessions ADD CONSTRAINT browser_sessions_browser_check
  CHECK (browser IN ('chromium', 'firefox', 'webkit', 'lightpanda'));
