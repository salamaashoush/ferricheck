-- Suites: a CI run ships its files by content, the control plane splits its
-- tests into units that workers lease from the job queue, and every attempt
-- of every test is recorded under the test's stable identity.

-- File contents, by SHA-256, kept once per organization under
-- orgs/{org}/blobs/. used_at moves each time a client names a blob, so the
-- maintenance loop deletes only what nobody has shipped for a while.
CREATE TABLE blobs (
  org_id     uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  digest     text NOT NULL CHECK (digest ~ '^[0-9a-f]{64}$'),
  size       bigint NOT NULL CHECK (size >= 0),
  created_at timestamptz NOT NULL DEFAULT now(),
  used_at    timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (org_id, digest)
);
CREATE INDEX blobs_used ON blobs (used_at);

-- A file tree (path, blob, executable bit) stored as JSON under
-- orgs/{org}/manifests/{digest}, named by the digest of those bytes.
CREATE TABLE manifests (
  org_id     uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  digest     text NOT NULL CHECK (digest ~ '^[0-9a-f]{64}$'),
  files      integer NOT NULL,
  size       bigint NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  used_at    timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (org_id, digest)
);
CREATE INDEX manifests_used ON manifests (used_at);

-- One run of a suite. mode says which ferridriver command runs it, manifest
-- and listing are the digests of its files and of ferridriver's listing of
-- its tests, workdir is the config's directory inside the manifest (config
-- the file there, when it is not the one ferridriver finds itself), and
-- source scopes test identities (a repository and directory) within the
-- project. A CI build and attempt names at most one run, so a retried step
-- gets the same one. status is running until every unit settles, then the
-- verdict; results_seq numbers its results in the order they committed.
CREATE TABLE suite_runs (
  id             uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id         uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id     uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  environment_id uuid,
  location_id    uuid NOT NULL REFERENCES locations(id) ON DELETE CASCADE,
  mode           text NOT NULL CHECK (mode IN ('test', 'bdd')),
  manifest       text NOT NULL,
  listing        text NOT NULL,
  workdir        text NOT NULL DEFAULT '',
  config         text,
  source         text NOT NULL,
  ci_provider    text,
  repository     text,
  branch         text,
  commit_sha     text,
  build_id       text,
  build_attempt  integer NOT NULL DEFAULT 1,
  build_url      text,
  labels         text[] NOT NULL DEFAULT '{}',
  browser        text NOT NULL DEFAULT 'chromium' CHECK (browser IN ('chromium', 'firefox', 'webkit')),
  max_failures   integer CHECK (max_failures > 0),
  retries        integer CHECK (retries BETWEEN 0 AND 10),
  workers        smallint NOT NULL DEFAULT 1 CHECK (workers BETWEEN 1 AND 32),
  env_names      text[] NOT NULL DEFAULT '{}',
  status         text NOT NULL DEFAULT 'running'
                 CHECK (status IN ('running', 'passed', 'failed', 'not_judged', 'cancelled')),
  reason         text,
  total          integer NOT NULL,
  passed         integer NOT NULL DEFAULT 0,
  failed         integer NOT NULL DEFAULT 0,
  flaky          integer NOT NULL DEFAULT 0,
  skipped        integer NOT NULL DEFAULT 0,
  results_seq    bigint NOT NULL DEFAULT 0,
  created_by     uuid REFERENCES users(id) ON DELETE SET NULL,
  api_key_id     uuid REFERENCES api_keys(id) ON DELETE SET NULL,
  created_at     timestamptz NOT NULL DEFAULT now(),
  started_at     timestamptz,
  finished_at    timestamptz,
  FOREIGN KEY (project_id, environment_id) REFERENCES environments (project_id, id) ON DELETE SET NULL (environment_id)
);
CREATE UNIQUE INDEX suite_runs_build ON suite_runs (org_id, project_id, build_id, build_attempt)
  WHERE build_id IS NOT NULL;
CREATE INDEX suite_runs_org ON suite_runs (org_id, id DESC);
CREATE INDEX suite_runs_project ON suite_runs (project_id, id DESC);

-- A group of tests run together by one worker: one suite job. delivery
-- counts how often the platform handed these tests out, a unit that
-- replaces a lost one carrying the tests it left without a final result.
CREATE TABLE suite_units (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  suite_run_id uuid NOT NULL REFERENCES suite_runs(id) ON DELETE CASCADE,
  ordinal      integer NOT NULL,
  tests        uuid[] NOT NULL,
  expected_ms  integer NOT NULL,
  -- How long its ferridriver may run before it is stopped.
  timeout_ms   integer NOT NULL,
  delivery     smallint NOT NULL DEFAULT 1,
  replaces     uuid REFERENCES suite_units(id) ON DELETE SET NULL,
  status       text NOT NULL DEFAULT 'queued'
               CHECK (status IN ('queued', 'running', 'passed', 'failed', 'lost', 'error', 'cancelled')),
  cause        text CHECK (cause IN ('check', 'platform')),
  error        text,
  exit_code    integer,
  runner_id    uuid REFERENCES runners(id) ON DELETE SET NULL,
  runner_name  text,
  events_seq   bigint NOT NULL DEFAULT 0,
  started_at   timestamptz,
  finished_at  timestamptz,
  UNIQUE (suite_run_id, ordinal)
);

-- The event lines a unit's ferridriver wrote, as the worker forwarded them
-- (step events left out), for reports merged from the whole run.
CREATE TABLE suite_unit_events (
  suite_unit_id uuid NOT NULL REFERENCES suite_units(id) ON DELETE CASCADE,
  seq           bigint NOT NULL,
  line          text NOT NULL,
  PRIMARY KEY (suite_unit_id, seq)
);

ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_kind_check CHECK (kind IN ('run', 'trial', 'explore', 'recording', 'suite'));
ALTER TABLE jobs ADD COLUMN suite_unit_id uuid REFERENCES suite_units(id) ON DELETE CASCADE;
CREATE INDEX jobs_suite_unit ON jobs (suite_unit_id) WHERE suite_unit_id IS NOT NULL;

-- A suite unit launches the browser its run asks for and waits behind
-- monitors and people, like any other work CI starts.
CREATE OR REPLACE FUNCTION job_browser(kind text, payload jsonb, check_kind text, check_config jsonb) RETURNS text
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT CASE
    WHEN kind = 'explore' THEN coalesce(payload->>'browser', 'chromium')
    WHEN kind = 'recording' THEN 'chromium'
    WHEN kind = 'suite' THEN coalesce(payload->>'browser', 'chromium')
    WHEN kind = 'run' AND check_kind = 'browser' THEN coalesce(check_config->>'browser', 'chromium')
    WHEN kind = 'run' AND check_kind IN ('performance', 'accessibility') THEN 'chromium'
    WHEN kind = 'trial' AND payload->'config'->>'kind' = 'browser'
      THEN coalesce(payload->'config'->'config'->>'browser', 'chromium')
    WHEN kind = 'trial' AND payload->'config'->>'kind' IN ('performance', 'accessibility') THEN 'chromium'
  END
$$;

CREATE OR REPLACE FUNCTION job_priority(kind text, trigger text) RETURNS smallint
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT CASE
    WHEN kind = 'run' AND trigger IN ('schedule', 'retry') THEN 30
    WHEN kind = 'run' AND trigger = 'api' THEN 10
    WHEN kind = 'suite' THEN 10
    ELSE 20
  END::smallint
$$;

-- The stable identity of a test: a ferridriver stableId within a source of
-- one project. Browser checks' tests are meant to land here too, under a
-- source of their own.
CREATE TABLE tests (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id       uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id   uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  source       text NOT NULL,
  stable_id    text NOT NULL,
  title_path   text[] NOT NULL,
  file         text NOT NULL,
  line         integer,
  -- ferridriver's own project (a browser configuration), not ferricheck's.
  config_project text NOT NULL DEFAULT '',
  repeat_index integer NOT NULL DEFAULT 0,
  tags         text[] NOT NULL DEFAULT '{}',
  created_at   timestamptz NOT NULL DEFAULT now(),
  seen_at      timestamptz NOT NULL DEFAULT now(),
  UNIQUE (project_id, source, stable_id)
);

-- One attempt of one test in one delivery. final is set on the attempt no
-- retry follows (it passed, was skipped, or used the last retry). seq is
-- the run's results_seq when it was recorded. suite_run_id is nullable so
-- runs of other kinds can record their tests here too.
CREATE TABLE test_results (
  id            uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id        uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  test_id       uuid NOT NULL REFERENCES tests(id) ON DELETE CASCADE,
  suite_run_id  uuid REFERENCES suite_runs(id) ON DELETE CASCADE,
  suite_unit_id uuid REFERENCES suite_units(id) ON DELETE CASCADE,
  seq           bigint NOT NULL,
  delivery      smallint NOT NULL DEFAULT 1,
  attempt       smallint NOT NULL,
  final         boolean NOT NULL,
  status        text NOT NULL CHECK (status IN ('passed', 'failed', 'timed_out', 'skipped', 'interrupted')),
  duration_ms   integer NOT NULL,
  started_at    timestamptz,
  error         text,
  error_stack   text,
  steps         jsonb NOT NULL DEFAULT '[]',
  artifacts     jsonb NOT NULL DEFAULT '[]',
  worker_index  integer,
  runner_id     uuid REFERENCES runners(id) ON DELETE SET NULL,
  runner_name   text,
  location_id   uuid REFERENCES locations(id) ON DELETE SET NULL,
  created_at    timestamptz NOT NULL DEFAULT now(),
  UNIQUE (suite_unit_id, test_id, attempt)
);
CREATE INDEX test_results_run ON test_results (suite_run_id, seq);
CREATE INDEX test_results_test ON test_results (test_id, id DESC);
