-- What a runner runs checks with, as it reports on every claim, and what
-- it is doing right now.
ALTER TABLE runners
  ADD COLUMN ferridriver_version text,
  ADD COLUMN browsers jsonb NOT NULL DEFAULT '[]',
  ADD COLUMN slots integer NOT NULL DEFAULT 0,
  ADD COLUMN in_flight integer NOT NULL DEFAULT 0,
  -- The runner's version and the control plane's when they were last
  -- compared, so an outdated runner is reported once per pair.
  ADD COLUMN version_checked text;

-- Where and on what each run ran. Copied onto the run rather than joined
-- through its job, because jobs are deleted two days after they finish
-- and runners can be revoked and deleted.
ALTER TABLE runs
  ADD COLUMN runner_id uuid,
  ADD COLUMN runner_name text,
  ADD COLUMN runner_version text,
  ADD COLUMN ferridriver_version text,
  ADD COLUMN browser_name text,
  ADD COLUMN browser_version text,
  -- The W3C trace context the run's requests carried.
  ADD COLUMN trace_id text,
  ADD COLUMN span_id text;

UPDATE runs r SET runner_id = j.runner_id, runner_name = rn.name, runner_version = rn.version
FROM jobs j JOIN runners rn ON rn.id = j.runner_id
WHERE r.job_id = j.id AND r.runner_id IS NULL;

-- A private location's TLS defaults for the checks that run there (a CA
-- bundle, a client certificate), and when it is reported as having no
-- runner. offline_alerted_at is set while that alert stands.
ALTER TABLE locations
  ADD COLUMN tls jsonb NOT NULL DEFAULT '{}',
  ADD COLUMN offline_alert_minutes integer DEFAULT 10 CHECK (offline_alert_minutes BETWEEN 2 AND 1440),
  ADD COLUMN offline_alerted_at timestamptz;

-- How an organization's checks take part in its own tracing: whether their
-- requests carry a traceparent, where a trace id links to, and the OTLP/HTTP
-- endpoint that receives one span per run. otlp_headers is encrypted JSON
-- (an API key usually travels in one). Alerts about the organization's
-- private locations go to platform_alert_channel_ids, or by email to its
-- owners and admins when there are none.
CREATE TABLE org_observability (
  org_id                     uuid PRIMARY KEY REFERENCES organizations(id) ON DELETE CASCADE,
  trace_propagation          boolean NOT NULL DEFAULT true,
  trace_state                text,
  trace_url_template         text,
  otlp_endpoint              text,
  otlp_headers               bytea,
  platform_alert_channel_ids uuid[] NOT NULL DEFAULT '{}',
  updated_at                 timestamptz NOT NULL DEFAULT now()
);

-- The outbox also carries alerts about private locations and runners, and
-- run spans for OTLP export. Those have no incident, and a location alert
-- with no channel goes to the organization's admins by email.
ALTER TABLE notifications
  ALTER COLUMN channel_id DROP NOT NULL,
  ADD CONSTRAINT notifications_target CHECK (
    channel_id IS NOT NULL OR event IN ('location.offline', 'location.recovered', 'runner.outdated', 'otlp.span'));
