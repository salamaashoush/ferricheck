CREATE TABLE suite_test_triage (
  suite_run_id    uuid NOT NULL REFERENCES suite_runs(id) ON DELETE CASCADE,
  test_id         uuid NOT NULL REFERENCES tests(id) ON DELETE CASCADE,
  org_id          uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  category        text CHECK (category IS NULL OR category IN (
                    'product_bug', 'automation_bug', 'environment', 'flaky', 'to_investigate'
                  )),
  issue_url       text CHECK (issue_url IS NULL OR (length(issue_url) <= 2000 AND issue_url ~ '^https?://')),
  note            text CHECK (note IS NULL OR length(note) <= 1000),
  updated_by      uuid REFERENCES users(id) ON DELETE SET NULL,
  api_key_id      uuid REFERENCES api_keys(id) ON DELETE SET NULL,
  updated_by_name text,
  updated_at      timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (suite_run_id, test_id),
  CHECK (category IS NOT NULL OR issue_url IS NOT NULL OR note IS NOT NULL)
);

CREATE INDEX suite_test_triage_org_test ON suite_test_triage (org_id, test_id, updated_at DESC);
