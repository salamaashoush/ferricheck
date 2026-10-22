-- CI federation: a project trusts a CI provider's OIDC id tokens whose
-- claims meet its conditions, and exchanges them for a short-lived API key.
-- conditions is a list of {claim, match: exact|glob, value}, every one of
-- which must hold. environment_ids are the environments whose secrets and
-- variables a token from this policy may release; an id whose environment
-- was deleted matches nothing.
CREATE TABLE trust_policies (
  id              uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id          uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id      uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  name            text NOT NULL,
  provider        text NOT NULL CHECK (provider IN ('github', 'gitlab', 'buildkite', 'custom')),
  issuer          text NOT NULL,
  audience        text NOT NULL,
  conditions      jsonb NOT NULL DEFAULT '[]',
  scopes          text[] NOT NULL,
  environment_ids uuid[] NOT NULL DEFAULT '{}',
  enabled         boolean NOT NULL DEFAULT true,
  created_by      uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at      timestamptz NOT NULL DEFAULT now(),
  updated_at      timestamptz NOT NULL DEFAULT now(),
  UNIQUE (project_id, name)
);
CREATE INDEX trust_policies_issuer ON trust_policies (org_id, issuer) WHERE enabled;

-- An exchanged token is an API key bound to the policy and the verified
-- claims. It is checked against the policy as it stands on every request,
-- and deleting the policy revokes it.
ALTER TABLE api_keys
  ADD COLUMN trust_policy_id uuid REFERENCES trust_policies(id) ON DELETE SET NULL,
  ADD COLUMN oidc_claims jsonb;
CREATE INDEX api_keys_trust_policy ON api_keys (trust_policy_id) WHERE trust_policy_id IS NOT NULL;

-- A suite run started with an exchanged token keeps the claims, so the
-- secrets its units read are released by them when each unit starts, even
-- after the token itself is gone.
ALTER TABLE suite_runs
  ADD COLUMN trust_policy_id uuid REFERENCES trust_policies(id) ON DELETE SET NULL,
  ADD COLUMN oidc_claims jsonb;

ALTER TABLE audit_log DROP CONSTRAINT audit_log_auth_method_check;
ALTER TABLE audit_log ADD CONSTRAINT audit_log_auth_method_check
  CHECK (auth_method IN ('session', 'api_key', 'mcp', 'password', 'github', 'google', 'sso', 'scim', 'system', 'oidc'));

-- Autoscaling: a pool may ask for a warm floor of workers by time window,
-- {timezone, windows: [{days: [1..7 ISO weekdays], start: "HH:MM", end: "HH:MM", workers}]},
-- surfaced in its signal so an autoscaler never lets a monitoring pool go
-- cold when a burst is due.
ALTER TABLE locations ADD COLUMN minimum_schedule jsonb NOT NULL DEFAULT '{"timezone": "UTC", "windows": []}';

-- The most workers any window covering `moment` asks for, in the schedule's own
-- time zone; a window runs from its start to its end on each of its days.
CREATE FUNCTION pool_desired_minimum(schedule jsonb, moment timestamptz) RETURNS integer
LANGUAGE sql STABLE PARALLEL SAFE AS $$
  SELECT coalesce(max((w->>'workers')::int), 0)
  FROM (SELECT moment AT TIME ZONE coalesce(schedule->>'timezone', 'UTC') AS local) l,
       jsonb_array_elements(coalesce(schedule->'windows', '[]')) w
  WHERE w->'days' @> to_jsonb(extract(isodow FROM l.local)::int)
    AND l.local::time >= (w->>'start')::time
    AND (l.local::time < (w->>'end')::time OR (w->>'end') = '24:00')
$$;

-- Active work per pool, for the autoscaling signal: one index over every
-- state a worker or the queue holds, so a signal never reads finished jobs.
CREATE INDEX jobs_active ON jobs (location_id) WHERE status IN ('queued', 'offered', 'leased');

-- Metering accrues from each job's lifecycle. finished_at is stamped when a
-- job leaves the queue or a worker for good, whichever path settles it;
-- platform_error marks work the platform lost or could not run, which is
-- never billed; metered_at marks a job the meter has counted.
ALTER TABLE jobs
  ADD COLUMN finished_at timestamptz,
  ADD COLUMN platform_error boolean NOT NULL DEFAULT false,
  ADD COLUMN metered_at timestamptz;

CREATE FUNCTION job_finished() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  NEW.finished_at := now();
  RETURN NEW;
END $$;

CREATE TRIGGER jobs_finished BEFORE UPDATE OF status ON jobs
  FOR EACH ROW WHEN (NEW.status IN ('done', 'cancelled') AND OLD.status NOT IN ('done', 'cancelled'))
  EXECUTE FUNCTION job_finished();

CREATE INDEX jobs_unmetered ON jobs (finished_at) WHERE finished_at IS NOT NULL AND metered_at IS NULL;
CREATE INDEX jobs_finished_at ON jobs (finished_at) WHERE finished_at IS NOT NULL;

-- Usage by hour. Pools carry no foreign key: usage outlives the pool it was
-- accrued on. usage_hourly is the job meter's (worker time and jobs by kind
-- and browser); usage_pool_hourly and usage_org_hourly are written when an
-- hour closes (concurrency, results) and replaced whole if it is closed
-- again.
CREATE TABLE usage_hourly (
  org_id        uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  hour          timestamptz NOT NULL,
  location_id   uuid NOT NULL,
  public        boolean NOT NULL,
  kind          text NOT NULL,
  browser       text NOT NULL DEFAULT '',
  jobs          integer NOT NULL DEFAULT 0,
  worker_ms     bigint NOT NULL DEFAULT 0,
  platform_jobs integer NOT NULL DEFAULT 0,
  PRIMARY KEY (org_id, hour, location_id, kind, browser)
);

CREATE TABLE usage_pool_hourly (
  org_id      uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  hour        timestamptz NOT NULL,
  location_id uuid NOT NULL,
  public      boolean NOT NULL,
  peak_slots  integer NOT NULL DEFAULT 0,
  slot_ms     bigint NOT NULL DEFAULT 0,
  PRIMARY KEY (org_id, hour, location_id)
);

CREATE TABLE usage_org_hourly (
  org_id        uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  hour          timestamptz NOT NULL,
  runs          integer NOT NULL DEFAULT 0,
  test_results  integer NOT NULL DEFAULT 0,
  peak_sessions integer NOT NULL DEFAULT 0,
  PRIMARY KEY (org_id, hour)
);

-- Each hour to close, claimed by one replica at a time.
CREATE TABLE usage_hours (
  hour      timestamptz PRIMARY KEY,
  closed_at timestamptz
);
CREATE INDEX usage_hours_open ON usage_hours (hour) WHERE closed_at IS NULL;
