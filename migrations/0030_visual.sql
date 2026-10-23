-- Visual comparisons: every toHaveScreenshot a suite or a browser check
-- makes is recorded against the test attempt that made it, and a project
-- can keep its baselines here instead of in its repository.

-- Where a project's baselines live, the branch others fall back to, and
-- whether a screenshot with no baseline fails its test or is recorded as
-- new for someone to approve.
ALTER TABLE projects ADD COLUMN visual_baselines text NOT NULL DEFAULT 'repository'
  CHECK (visual_baselines IN ('repository', 'managed'));
ALTER TABLE projects ADD COLUMN visual_branch text NOT NULL DEFAULT 'main';
ALTER TABLE projects ADD COLUMN visual_missing text NOT NULL DEFAULT 'new'
  CHECK (visual_missing IN ('new', 'fail'));

-- The approved image for one screenshot of one test, per browser, platform
-- and branch. digest names a blob of the organization; path is where the
-- runner puts it under the job's baseline directory, as ferridriver's
-- path template resolved it when the image was first recorded.
CREATE TABLE visual_baselines (
  id               uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id           uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id       uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  test_id          uuid NOT NULL REFERENCES tests(id) ON DELETE CASCADE,
  name             text NOT NULL,
  browser          text NOT NULL CHECK (browser IN ('chromium', 'firefox', 'webkit')),
  platform         text NOT NULL,
  branch           text NOT NULL,
  path             text NOT NULL,
  digest           text NOT NULL CHECK (digest ~ '^[0-9a-f]{64}$'),
  width            integer,
  height           integer,
  -- The comparison whose actual image this is. Comparisons go with their
  -- runs' retention, so no foreign key.
  comparison_id    uuid,
  approved_by      uuid REFERENCES users(id) ON DELETE SET NULL,
  approved_by_name text,
  approved_via     text NOT NULL,
  approved_at      timestamptz NOT NULL DEFAULT now(),
  UNIQUE (test_id, name, browser, platform, branch)
);
CREATE INDEX visual_baselines_project ON visual_baselines (project_id, branch);
CREATE INDEX visual_baselines_digest ON visual_baselines (org_id, digest);

-- One screenshot comparison of one test attempt. status is what it found
-- (passed, changed, new, missing); review is set on the ones a person
-- decides on (changed and new with an image to approve). branch is the
-- branch the run's baselines came from, baseline_branch the one the image
-- compared against was found on (the default branch when the run's own
-- had none). Digests name blobs of the organization.
CREATE TABLE visual_comparisons (
  id                   uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id               uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id           uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  test_id              uuid NOT NULL REFERENCES tests(id) ON DELETE CASCADE,
  test_result_id       uuid NOT NULL REFERENCES test_results(id) ON DELETE CASCADE,
  suite_run_id         uuid REFERENCES suite_runs(id) ON DELETE CASCADE,
  check_id             uuid REFERENCES checks(id) ON DELETE CASCADE,
  -- A monitor run: runs is partitioned and dropped a month at a time.
  run_id               uuid,
  name                 text NOT NULL,
  browser              text NOT NULL,
  platform             text NOT NULL,
  branch               text NOT NULL,
  managed              boolean NOT NULL,
  path                 text,
  status               text NOT NULL CHECK (status IN ('passed', 'changed', 'new', 'missing')),
  failed               boolean NOT NULL DEFAULT false,
  message              text,
  diff_pixels          bigint,
  diff_ratio           double precision,
  width                integer,
  height               integer,
  threshold            double precision,
  max_diff_pixels      bigint,
  max_diff_pixel_ratio double precision,
  actual_digest        text,
  expected_digest      text,
  diff_digest          text,
  baseline_id          uuid,
  baseline_branch      text,
  review               text CHECK (review IN ('unreviewed', 'approved', 'rejected')),
  review_via           text,
  reviewed_by          uuid REFERENCES users(id) ON DELETE SET NULL,
  reviewed_by_name     text,
  reviewed_at          timestamptz,
  review_comment       text,
  created_at           timestamptz NOT NULL DEFAULT now(),
  UNIQUE (test_result_id, name)
);
CREATE INDEX visual_comparisons_suite_run ON visual_comparisons (suite_run_id) WHERE suite_run_id IS NOT NULL;
CREATE INDEX visual_comparisons_run ON visual_comparisons (run_id) WHERE run_id IS NOT NULL;
CREATE INDEX visual_comparisons_check ON visual_comparisons (check_id, id DESC) WHERE check_id IS NOT NULL;
CREATE INDEX visual_comparisons_unreviewed ON visual_comparisons (project_id, id DESC) WHERE review = 'unreviewed';
CREATE INDEX visual_comparisons_key ON visual_comparisons (test_id, name, browser, platform, branch, id DESC)
  WHERE status <> 'passed';
-- The blob sweep keeps every image a comparison shows.
CREATE INDEX visual_comparisons_actual ON visual_comparisons (org_id, actual_digest) WHERE actual_digest IS NOT NULL;
CREATE INDEX visual_comparisons_expected ON visual_comparisons (org_id, expected_digest)
  WHERE expected_digest IS NOT NULL AND status <> 'passed';
CREATE INDEX visual_comparisons_diff ON visual_comparisons (org_id, diff_digest) WHERE diff_digest IS NOT NULL;
