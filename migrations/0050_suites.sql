-- Suites -----------------------------------------------------------------

-- A suite is one ferridriver project in one repository directory: what a
-- run's source names (acme/web:e2e). The first run of a source in a project
-- creates it; its name starts as the source. default_branch is taken from
-- CI the first time a run reports one and is the branch its health, flake
-- history and baselines are read on.
CREATE TABLE suites (
  id                  uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id              uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id          uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  source              text NOT NULL,
  name                text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
  default_branch      text CHECK (length(default_branch) BETWEEN 1 AND 255),
  -- Tell the suite's channels about every branch, each compared with
  -- itself, not only the default one.
  notify_every_branch boolean NOT NULL DEFAULT false,
  created_at          timestamptz NOT NULL DEFAULT now(),
  last_run_at         timestamptz,
  UNIQUE (project_id, source)
);
CREATE INDEX suites_org ON suites (org_id, project_id);

-- The alert channels a suite tells when it fails or recovers. A channel a
-- suite names is not deleted from under it: the delete is refused.
CREATE TABLE suite_channels (
  suite_id   uuid NOT NULL REFERENCES suites(id) ON DELETE CASCADE,
  channel_id uuid NOT NULL REFERENCES alert_channels(id),
  PRIMARY KEY (suite_id, channel_id)
);
CREATE INDEX suite_channels_channel ON suite_channels (channel_id);

INSERT INTO suites (org_id, project_id, source, name, created_at, last_run_at)
SELECT org_id, project_id, source, left(source, 100), min(created_at), max(created_at)
FROM suite_runs GROUP BY org_id, project_id, source;

-- message is the commit's subject, trigger what started the run in CI.
-- fingerprint hashes what the run does, so legs of one CI build that differ
-- (a browser, labels, files) are runs of their own while a retried step
-- finds its run. only_failed runs the tests without a final pass across
-- rerun_of's chain. muted holds the tests muted when the run started, which
-- cannot fail it. stopped_by says who or what stopped it early.
ALTER TABLE suite_runs
  ADD COLUMN suite_id         uuid REFERENCES suites(id) ON DELETE CASCADE,
  ADD COLUMN message          text,
  ADD COLUMN pull_request     integer,
  ADD COLUMN trigger          text NOT NULL DEFAULT 'local'
                              CHECK (trigger IN ('push', 'pull_request', 'schedule', 'manual', 'local')),
  ADD COLUMN fingerprint      text NOT NULL DEFAULT '',
  ADD COLUMN rerun_of         uuid REFERENCES suite_runs(id) ON DELETE SET NULL,
  ADD COLUMN only_failed      boolean NOT NULL DEFAULT false,
  ADD COLUMN stopped_by       text CHECK (stopped_by IN ('person', 'api_key', 'ci', 'max_failures')),
  ADD COLUMN stopped_by_name  text,
  ADD COLUMN prioritized      integer NOT NULL DEFAULT 0,
  ADD COLUMN prioritized_from uuid REFERENCES suite_runs(id) ON DELETE SET NULL,
  ADD COLUMN muted            uuid[] NOT NULL DEFAULT '{}',
  ADD COLUMN muted_failed     integer NOT NULL DEFAULT 0;

UPDATE suite_runs r SET suite_id = s.id, trigger = CASE WHEN r.ci_provider IS NULL THEN 'local' ELSE 'push' END
FROM suites s WHERE s.project_id = r.project_id AND s.source = r.source;

ALTER TABLE suite_runs ALTER COLUMN suite_id SET NOT NULL;
ALTER TABLE suite_runs DROP COLUMN source;

DROP INDEX suite_runs_build;
CREATE UNIQUE INDEX suite_runs_build ON suite_runs (project_id, build_id, build_attempt, fingerprint)
  WHERE build_id IS NOT NULL;
CREATE INDEX suite_runs_suite ON suite_runs (suite_id, id DESC);
CREATE INDEX suite_runs_suite_branch ON suite_runs (suite_id, branch, id DESC);

-- A test whose failures cannot fail a run until `until`: it still runs and
-- records its attempts. Who muted it, and why, is kept with it.
CREATE TABLE test_mutes (
  test_id     uuid PRIMARY KEY REFERENCES tests(id) ON DELETE CASCADE,
  org_id      uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  reason      text NOT NULL CHECK (length(reason) BETWEEN 1 AND 500),
  until       timestamptz NOT NULL,
  muted_by    uuid REFERENCES users(id) ON DELETE SET NULL,
  api_key_id  uuid REFERENCES api_keys(id) ON DELETE SET NULL,
  by_name     text,
  created_at  timestamptz NOT NULL DEFAULT now()
);
