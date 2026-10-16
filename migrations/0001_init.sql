CREATE EXTENSION IF NOT EXISTS citext;

-- Identity -------------------------------------------------------------------

CREATE TABLE users (
  id                uuid PRIMARY KEY DEFAULT uuidv7(),
  email             citext NOT NULL UNIQUE,
  name              text NOT NULL,
  password_hash     text,
  email_verified_at timestamptz,
  is_staff          boolean NOT NULL DEFAULT false,
  weekly_digest     boolean NOT NULL DEFAULT true,
  created_at        timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE organizations (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  slug       text NOT NULL UNIQUE CHECK (slug ~ '^[a-z0-9][a-z0-9-]{1,38}[a-z0-9]$'),
  name       text NOT NULL,
  plan       text NOT NULL DEFAULT 'free',
  -- Stripe's ids; the plan follows the subscription's status by webhook.
  stripe_customer_id     text UNIQUE,
  stripe_subscription_id text UNIQUE,
  billing_status         text,
  digest_sent_at         timestamptz,
  created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE memberships (
  org_id     uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  user_id    uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  role       text NOT NULL CHECK (role IN ('owner', 'admin', 'member', 'viewer')),
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (org_id, user_id)
);
CREATE INDEX memberships_user ON memberships (user_id);

CREATE TABLE invitations (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id      uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  email       citext NOT NULL,
  role        text NOT NULL CHECK (role IN ('admin', 'member', 'viewer')),
  token_hash  bytea NOT NULL UNIQUE,
  invited_by  uuid REFERENCES users(id) ON DELETE SET NULL,
  expires_at  timestamptz NOT NULL,
  accepted_at timestamptz,
  created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX invitations_org ON invitations (org_id) WHERE accepted_at IS NULL;

CREATE TABLE sessions (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  user_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  token_hash   bytea NOT NULL UNIQUE,
  user_agent   text,
  ip           inet,
  created_at   timestamptz NOT NULL DEFAULT now(),
  last_seen_at timestamptz NOT NULL DEFAULT now(),
  expires_at   timestamptz NOT NULL
);
CREATE INDEX sessions_user ON sessions (user_id);
CREATE INDEX sessions_expiry ON sessions (expires_at);

-- Sign-in through an identity provider; one user may have several.
CREATE TABLE identities (
  provider   text NOT NULL CHECK (provider IN ('github', 'google')),
  subject    text NOT NULL,
  user_id    uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  email      citext NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (provider, subject)
);
CREATE INDEX identities_user ON identities (user_id);

CREATE TABLE email_tokens (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  user_id    uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  purpose    text NOT NULL CHECK (purpose IN ('verify', 'reset')),
  token_hash bytea NOT NULL UNIQUE,
  expires_at timestamptz NOT NULL,
  used_at    timestamptz
);

CREATE TABLE api_keys (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id       uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  name         text NOT NULL,
  prefix       text NOT NULL,
  token_hash   bytea NOT NULL UNIQUE,
  role         text NOT NULL CHECK (role IN ('admin', 'member', 'viewer')),
  created_by   uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at   timestamptz NOT NULL DEFAULT now(),
  last_used_at timestamptz,
  expires_at   timestamptz,
  revoked_at   timestamptz
);
CREATE INDEX api_keys_org ON api_keys (org_id);

-- Where checks run -------------------------------------------------------------

-- org_id NULL is a public location run by the platform; otherwise a private
-- location belonging to one organization.
CREATE TABLE locations (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id     uuid REFERENCES organizations(id) ON DELETE CASCADE,
  slug       text NOT NULL,
  name       text NOT NULL,
  region     text NOT NULL DEFAULT '',
  created_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX locations_slug ON locations (coalesce(org_id, '00000000-0000-0000-0000-000000000000'::uuid), slug);

-- Heartbeat results are produced by the control plane itself; this location
-- stands for it in check_state and the rollups. Never offered for checks.
INSERT INTO locations (id, slug, name, region)
VALUES ('00000000-0000-0000-0000-000000000001', 'control-plane', 'Control plane', '');

CREATE TABLE runners (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  location_id  uuid NOT NULL REFERENCES locations(id) ON DELETE CASCADE,
  name         text NOT NULL,
  token_hash   bytea NOT NULL UNIQUE,
  version      text,
  capacity     integer NOT NULL DEFAULT 0,
  created_at   timestamptz NOT NULL DEFAULT now(),
  last_seen_at timestamptz,
  revoked_at   timestamptz
);
CREATE INDEX runners_location ON runners (location_id);

-- What runs --------------------------------------------------------------------

CREATE TABLE projects (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id     uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  slug       text NOT NULL CHECK (slug ~ '^[a-z0-9][a-z0-9-]{0,62}$'),
  name       text NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE (org_id, slug)
);

CREATE TABLE checks (
  id                 uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id             uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id         uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  name               text NOT NULL,
  kind               text NOT NULL CHECK (kind IN ('http', 'tcp', 'browser', 'performance', 'heartbeat')),
  config             jsonb NOT NULL,
  enabled            boolean NOT NULL DEFAULT true,
  interval_seconds   integer NOT NULL CHECK (interval_seconds >= 10),
  timeout_ms         integer NOT NULL CHECK (timeout_ms BETWEEN 1000 AND 600000),
  retries            smallint NOT NULL DEFAULT 0 CHECK (retries BETWEEN 0 AND 3),
  degraded_ms        integer,
  failure_threshold  smallint NOT NULL DEFAULT 1 CHECK (failure_threshold BETWEEN 1 AND 10),
  recovery_threshold smallint NOT NULL DEFAULT 1 CHECK (recovery_threshold BETWEEN 1 AND 10),
  tags               text[] NOT NULL DEFAULT '{}',
  muted_until        timestamptz,
  -- heartbeat checks: the secret path segment the monitored job pings.
  ping_token         text UNIQUE,
  -- set by `ferricheck deploy`: the check's name in the code that declares it.
  key                text CHECK (key ~ '^[a-z0-9][a-z0-9_-]{0,62}$'),
  version            integer NOT NULL DEFAULT 1,
  created_at         timestamptz NOT NULL DEFAULT now(),
  updated_at         timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX checks_org ON checks (org_id, project_id);
CREATE INDEX checks_tags ON checks USING gin (tags);
CREATE UNIQUE INDEX checks_key ON checks (project_id, key) WHERE key IS NOT NULL;

CREATE TABLE check_locations (
  check_id    uuid NOT NULL REFERENCES checks(id) ON DELETE CASCADE,
  location_id uuid NOT NULL REFERENCES locations(id) ON DELETE CASCADE,
  PRIMARY KEY (check_id, location_id)
);

-- One row per check and location with the time it next runs. The scheduler
-- claims due rows with SKIP LOCKED and pushes next_run_at forward.
CREATE TABLE schedules (
  check_id    uuid NOT NULL REFERENCES checks(id) ON DELETE CASCADE,
  location_id uuid NOT NULL REFERENCES locations(id) ON DELETE CASCADE,
  next_run_at timestamptz NOT NULL,
  PRIMARY KEY (check_id, location_id)
);
CREATE INDEX schedules_due ON schedules (next_run_at);

-- Heartbeat deadlines live here rather than in schedules: no runner is
-- involved, the control plane fails the check itself when one passes.
CREATE TABLE heartbeat_deadlines (
  check_id     uuid PRIMARY KEY REFERENCES checks(id) ON DELETE CASCADE,
  deadline_at  timestamptz NOT NULL,
  last_ping_at timestamptz
);
CREATE INDEX heartbeat_due ON heartbeat_deadlines (deadline_at);

CREATE TABLE secrets (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id     uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id uuid REFERENCES projects(id) ON DELETE CASCADE,
  name       text NOT NULL CHECK (name ~ '^[A-Z_][A-Z0-9_]{0,63}$'),
  ciphertext bytea NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX secrets_name ON secrets (org_id, coalesce(project_id, '00000000-0000-0000-0000-000000000000'::uuid), name);

-- Queue ------------------------------------------------------------------------

CREATE TABLE jobs (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id       uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  check_id     uuid REFERENCES checks(id) ON DELETE CASCADE,
  location_id  uuid NOT NULL REFERENCES locations(id) ON DELETE CASCADE,
  kind         text NOT NULL DEFAULT 'run' CHECK (kind IN ('run', 'trial', 'explore')),
  trigger      text NOT NULL DEFAULT 'schedule' CHECK (trigger IN ('schedule', 'manual', 'api', 'retry', 'draft')),
  status       text NOT NULL DEFAULT 'queued' CHECK (status IN ('queued', 'leased', 'done', 'cancelled')),
  -- trial and explore jobs carry their own check definition.
  payload      jsonb,
  attempt      smallint NOT NULL DEFAULT 0,
  scheduled_at timestamptz NOT NULL DEFAULT now(),
  leased_at    timestamptz,
  lease_until  timestamptz,
  runner_id    uuid REFERENCES runners(id) ON DELETE SET NULL,
  draft_id     uuid,
  -- trial and explore jobs keep their report here instead of in runs.
  result       jsonb,
  created_by   uuid REFERENCES users(id) ON DELETE SET NULL
);
CREATE INDEX jobs_queued ON jobs (location_id, scheduled_at) WHERE status = 'queued';
CREATE INDEX jobs_leased ON jobs (lease_until) WHERE status = 'leased';
CREATE INDEX jobs_done ON jobs (scheduled_at) WHERE status IN ('done', 'cancelled');
CREATE INDEX jobs_active_check ON jobs (check_id, location_id) WHERE status IN ('queued', 'leased');

-- Results ----------------------------------------------------------------------

-- UUIDv7 ids lead with their creation time in milliseconds, so ranging the
-- partitions over id splits the table by month without a separate column, and
-- a lookup by id alone prunes to one partition.
CREATE FUNCTION uuid_floor(ts timestamptz) RETURNS uuid
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT (substr(h, 1, 8) || '-' || substr(h, 9, 4) || '-0000-0000-000000000000')::uuid
  FROM (SELECT lpad(to_hex((extract(epoch FROM ts) * 1000)::bigint), 12, '0') AS h) AS t
$$;

CREATE TABLE runs (
  id            uuid NOT NULL DEFAULT uuidv7(),
  org_id        uuid NOT NULL,
  check_id      uuid NOT NULL,
  location_id   uuid,
  job_id        uuid,
  trigger       text NOT NULL,
  status        text NOT NULL CHECK (status IN ('passed', 'degraded', 'failed', 'error')),
  attempt       smallint NOT NULL DEFAULT 0,
  started_at    timestamptz NOT NULL,
  duration_ms   integer NOT NULL,
  error         text,
  -- assertions, steps, timings, web vitals: whatever the executor reports.
  detail        jsonb NOT NULL DEFAULT '{}',
  artifacts     jsonb NOT NULL DEFAULT '[]',
  diagnosis     jsonb,
  in_maintenance boolean NOT NULL DEFAULT false,
  PRIMARY KEY (id)
) PARTITION BY RANGE (id);
CREATE INDEX runs_check ON runs (check_id, id DESC);
CREATE INDEX runs_org ON runs (org_id, id DESC);

CREATE FUNCTION ensure_runs_partition(month date) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE
  start_month date := date_trunc('month', month);
  name text := 'runs_' || to_char(start_month, 'YYYY_MM');
BEGIN
  EXECUTE format(
    'CREATE TABLE IF NOT EXISTS %I PARTITION OF runs FOR VALUES FROM (%L) TO (%L)',
    name, uuid_floor(start_month), uuid_floor(start_month + interval '1 month'));
END
$$;

SELECT ensure_runs_partition((now() + make_interval(months => m))::date) FROM generate_series(-1, 2) AS m;

-- Current state per check and location; dashboards read this, not runs.
CREATE TABLE check_state (
  check_id             uuid NOT NULL REFERENCES checks(id) ON DELETE CASCADE,
  location_id          uuid NOT NULL REFERENCES locations(id) ON DELETE CASCADE,
  status               text NOT NULL,
  consecutive_failures integer NOT NULL DEFAULT 0,
  consecutive_passes   integer NOT NULL DEFAULT 0,
  last_run_id          uuid NOT NULL,
  last_run_at          timestamptz NOT NULL,
  last_duration_ms     integer NOT NULL,
  PRIMARY KEY (check_id, location_id)
);

-- Hourly rollup. histogram holds counts per latency bucket (bounds fixed in
-- ferricheck-core), so a percentile over any window is a sum of buckets.
CREATE TABLE check_stats_hourly (
  check_id    uuid NOT NULL REFERENCES checks(id) ON DELETE CASCADE,
  location_id uuid NOT NULL REFERENCES locations(id) ON DELETE CASCADE,
  hour        timestamptz NOT NULL,
  runs        integer NOT NULL,
  failures    integer NOT NULL,
  degraded    integer NOT NULL,
  duration_sum bigint NOT NULL,
  histogram   integer[] NOT NULL,
  PRIMARY KEY (check_id, hour, location_id)
);

CREATE FUNCTION int_array_add(a integer[], b integer[]) RETURNS integer[]
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT CASE WHEN a IS NULL THEN b ELSE ARRAY(SELECT x + y FROM unnest(a, b) AS t(x, y)) END
$$;

-- Element-wise sum of rollup histograms.
CREATE AGGREGATE histogram_sum(integer[]) (SFUNC = int_array_add, STYPE = integer[], PARALLEL = SAFE);

-- Incidents and alerting ----------------------------------------------------------

CREATE TABLE incidents (
  id              uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id          uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  check_id        uuid NOT NULL REFERENCES checks(id) ON DELETE CASCADE,
  status          text NOT NULL CHECK (status IN ('open', 'acknowledged', 'resolved')),
  title           text NOT NULL,
  cause           text,
  opened_at       timestamptz NOT NULL DEFAULT now(),
  acknowledged_at timestamptz,
  acknowledged_by uuid REFERENCES users(id) ON DELETE SET NULL,
  resolved_at     timestamptz,
  first_run_id    uuid NOT NULL,
  last_run_id     uuid NOT NULL,
  failing_locations uuid[] NOT NULL DEFAULT '{}'
);
CREATE UNIQUE INDEX incidents_one_open ON incidents (check_id) WHERE status <> 'resolved';
CREATE INDEX incidents_org ON incidents (org_id, id DESC);

CREATE TABLE incident_events (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  incident_id uuid NOT NULL REFERENCES incidents(id) ON DELETE CASCADE,
  kind        text NOT NULL,
  body        text NOT NULL DEFAULT '',
  author_id   uuid REFERENCES users(id) ON DELETE SET NULL,
  run_id      uuid,
  created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX incident_events_incident ON incident_events (incident_id, id);

CREATE TABLE alert_channels (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id     uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  kind       text NOT NULL CHECK (kind IN ('email', 'slack', 'webhook', 'pagerduty', 'discord', 'teams')),
  name       text NOT NULL,
  -- encrypted JSON: webhook URLs and routing keys are credentials.
  config     bytea NOT NULL,
  -- the non-secret part shown back in the UI (e.g. a masked URL).
  summary    text NOT NULL DEFAULT '',
  enabled    boolean NOT NULL DEFAULT true,
  created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX alert_channels_org ON alert_channels (org_id);

-- Which channels hear about which checks: a row with neither project nor check
-- covers the whole organization.
CREATE TABLE alert_routes (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id      uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  channel_id  uuid NOT NULL REFERENCES alert_channels(id) ON DELETE CASCADE,
  project_id  uuid REFERENCES projects(id) ON DELETE CASCADE,
  check_id    uuid REFERENCES checks(id) ON DELETE CASCADE,
  events      text[] NOT NULL DEFAULT '{opened,resolved}',
  CHECK (project_id IS NULL OR check_id IS NULL)
);
CREATE INDEX alert_routes_org ON alert_routes (org_id);

-- Outbox: written in the same transaction as the incident change, delivered
-- by the notifier with retries.
CREATE TABLE notifications (
  id              uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id          uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  channel_id      uuid NOT NULL REFERENCES alert_channels(id) ON DELETE CASCADE,
  incident_id     uuid REFERENCES incidents(id) ON DELETE CASCADE,
  event           text NOT NULL,
  payload         jsonb NOT NULL,
  status          text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'sent', 'failed')),
  attempts        smallint NOT NULL DEFAULT 0,
  next_attempt_at timestamptz NOT NULL DEFAULT now(),
  last_error      text,
  sent_at         timestamptz,
  created_at      timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX notifications_pending ON notifications (next_attempt_at) WHERE status = 'pending';
CREATE INDEX notifications_org ON notifications (org_id, id DESC);

CREATE TABLE maintenance_windows (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id     uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  name       text NOT NULL,
  starts_at  timestamptz NOT NULL,
  ends_at    timestamptz NOT NULL CHECK (ends_at > starts_at),
  -- empty means every check in the organization.
  check_ids  uuid[] NOT NULL DEFAULT '{}',
  created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX maintenance_org ON maintenance_windows (org_id, ends_at);

-- Status pages ------------------------------------------------------------------

CREATE TABLE status_pages (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id      uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  slug        text NOT NULL UNIQUE CHECK (slug ~ '^[a-z0-9][a-z0-9-]{1,62}$'),
  title       text NOT NULL,
  description text NOT NULL DEFAULT '',
  custom_domain text UNIQUE,
  published   boolean NOT NULL DEFAULT false,
  created_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE status_page_components (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  page_id    uuid NOT NULL REFERENCES status_pages(id) ON DELETE CASCADE,
  check_id   uuid NOT NULL REFERENCES checks(id) ON DELETE CASCADE,
  name       text NOT NULL,
  group_name text NOT NULL DEFAULT '',
  position   integer NOT NULL DEFAULT 0
);
CREATE INDEX status_page_components_page ON status_page_components (page_id, position);

CREATE TABLE status_page_notices (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  page_id     uuid NOT NULL REFERENCES status_pages(id) ON DELETE CASCADE,
  title       text NOT NULL,
  status      text NOT NULL CHECK (status IN ('investigating', 'identified', 'monitoring', 'resolved', 'scheduled')),
  impact      text NOT NULL CHECK (impact IN ('none', 'minor', 'major', 'critical')),
  body        text NOT NULL DEFAULT '',
  created_at  timestamptz NOT NULL DEFAULT now(),
  updated_at  timestamptz NOT NULL DEFAULT now(),
  resolved_at timestamptz
);
CREATE INDEX status_page_notices_page ON status_page_notices (page_id, id DESC);

-- AI drafting --------------------------------------------------------------------

CREATE TABLE check_drafts (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id     uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  goal       text NOT NULL,
  url        text NOT NULL,
  status     text NOT NULL CHECK (status IN ('exploring', 'writing', 'trying', 'ready', 'failed')),
  script     text,
  error      text,
  transcript jsonb NOT NULL DEFAULT '[]',
  attempts   smallint NOT NULL DEFAULT 0,
  created_by uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX check_drafts_org ON check_drafts (org_id, id DESC);

-- Accounting --------------------------------------------------------------------

CREATE TABLE audit_log (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id     uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  actor_user uuid REFERENCES users(id) ON DELETE SET NULL,
  actor_key  uuid REFERENCES api_keys(id) ON DELETE SET NULL,
  action     text NOT NULL,
  target     text NOT NULL DEFAULT '',
  data       jsonb NOT NULL DEFAULT '{}',
  ip         inet,
  created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX audit_log_org ON audit_log (org_id, id DESC);

CREATE TABLE usage_daily (
  org_id          uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  day             date NOT NULL,
  api_runs        integer NOT NULL DEFAULT 0,
  browser_runs    integer NOT NULL DEFAULT 0,
  browser_seconds bigint NOT NULL DEFAULT 0,
  PRIMARY KEY (org_id, day)
);
