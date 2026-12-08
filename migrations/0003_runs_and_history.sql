-- v0.1.0 baseline (3/6): partitioned runs, hourly rollups, compaction, SLOs, and change events.

-- Tables

CREATE TABLE artifact_expiry (
    key text NOT NULL,
    expires_at timestamp with time zone NOT NULL
);

CREATE TABLE change_event_sources (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    name text NOT NULL,
    provider text NOT NULL,
    secret_ciphertext bytea NOT NULL,
    environment text,
    enabled boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    last_received_at timestamp with time zone,
    CONSTRAINT change_event_sources_provider_check CHECK ((provider = ANY (ARRAY['github'::text, 'gitlab'::text, 'vercel'::text, 'argocd'::text, 'launchdarkly'::text, 'generic'::text])))
);

CREATE TABLE change_events (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    kind text DEFAULT 'deploy'::text NOT NULL,
    title text NOT NULL,
    version text,
    environment text,
    commit_sha text,
    url text,
    source text DEFAULT 'api'::text NOT NULL,
    metadata jsonb DEFAULT '{}'::jsonb NOT NULL,
    occurred_at timestamp with time zone DEFAULT now() NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT change_events_kind_check CHECK ((kind = ANY (ARRAY['deploy'::text, 'config'::text, 'feature_flag'::text, 'incident'::text, 'other'::text])))
);

CREATE TABLE check_metrics_hourly (
    check_id uuid NOT NULL,
    location_id uuid NOT NULL,
    hour timestamp with time zone NOT NULL,
    name text NOT NULL,
    unit text,
    samples integer NOT NULL,
    total double precision NOT NULL,
    minimum double precision NOT NULL,
    maximum double precision NOT NULL
);

CREATE TABLE check_stats_hourly (
    check_id uuid NOT NULL,
    location_id uuid NOT NULL,
    hour timestamp with time zone NOT NULL,
    runs integer NOT NULL,
    failures integer NOT NULL,
    degraded integer NOT NULL,
    duration_sum bigint NOT NULL,
    histogram integer[] NOT NULL,
    maintenance_runs integer DEFAULT 0 NOT NULL,
    maintenance_failures integer DEFAULT 0 NOT NULL,
    flaky integer DEFAULT 0 NOT NULL
);

CREATE TABLE check_unjudged_hourly (
    check_id uuid NOT NULL,
    location_id uuid NOT NULL,
    hour timestamp with time zone NOT NULL,
    runs integer NOT NULL,
    duration_sum bigint NOT NULL
);

CREATE TABLE check_vitals_hourly (
    check_id uuid NOT NULL,
    location_id uuid NOT NULL,
    hour timestamp with time zone NOT NULL,
    samples integer NOT NULL,
    lcp_samples integer NOT NULL,
    lcp_sum double precision NOT NULL,
    fcp_samples integer NOT NULL,
    fcp_sum double precision NOT NULL,
    cls_samples integer NOT NULL,
    cls_sum double precision NOT NULL,
    ttfb_samples integer NOT NULL,
    ttfb_sum double precision NOT NULL,
    load_samples integer NOT NULL,
    load_sum double precision NOT NULL,
    requests_sum bigint NOT NULL,
    transfer_sum bigint NOT NULL
);

CREATE TABLE run_compaction_changes (
    source text NOT NULL,
    id uuid NOT NULL
);

CREATE TABLE run_compactions (
    target text NOT NULL,
    sources text[] NOT NULL,
    starts_at timestamp with time zone NOT NULL,
    ends_at timestamp with time zone NOT NULL,
    everything boolean NOT NULL,
    copied_to uuid,
    verified_at timestamp with time zone,
    swapped_at timestamp with time zone,
    cleared_to uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE runs (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    check_id uuid NOT NULL,
    location_id uuid,
    job_id uuid,
    trigger text NOT NULL,
    status text NOT NULL,
    attempt smallint DEFAULT 0 NOT NULL,
    started_at timestamp with time zone NOT NULL,
    duration_ms integer NOT NULL,
    error text,
    detail jsonb DEFAULT '{}'::jsonb NOT NULL,
    artifacts jsonb DEFAULT '[]'::jsonb NOT NULL,
    diagnosis jsonb,
    in_maintenance boolean DEFAULT false NOT NULL,
    retry_of uuid,
    check_version integer,
    error_cause text,
    runner_id uuid,
    runner_name text,
    runner_version text,
    ferridriver_version text,
    browser_name text,
    browser_version text,
    trace_id text,
    span_id text,
    flaky boolean DEFAULT false NOT NULL,
    tunnel_id uuid,
    tunnel_name text,
    readings jsonb,
    keep boolean DEFAULT false NOT NULL,
    CONSTRAINT runs_error_cause_check CHECK ((error_cause = ANY (ARRAY['check'::text, 'platform'::text, 'tunnel_offline'::text, 'configuration'::text]))),
    CONSTRAINT runs_status_check CHECK ((status = ANY (ARRAY['passed'::text, 'degraded'::text, 'failed'::text, 'error'::text])))
)
PARTITION BY RANGE (id);

CREATE TABLE slo_alert_states (
    slo_id uuid NOT NULL,
    rule_name text NOT NULL,
    firing boolean DEFAULT false NOT NULL,
    fired_at timestamp with time zone,
    resolved_at timestamp with time zone,
    last_burn_rate_long double precision,
    last_burn_rate_short double precision,
    updated_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE slos (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    name text NOT NULL,
    description text DEFAULT ''::text NOT NULL,
    check_ids uuid[] DEFAULT '{}'::uuid[] NOT NULL,
    sli_kind text NOT NULL,
    latency_threshold_ms integer,
    target_pct double precision NOT NULL,
    window_days integer DEFAULT 28 NOT NULL,
    burn_rate_rules jsonb DEFAULT '[]'::jsonb NOT NULL,
    min_runs_for_alert integer DEFAULT 20 NOT NULL,
    enabled boolean DEFAULT true NOT NULL,
    last_evaluated_at timestamp with time zone,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT slos_check CHECK (((sli_kind = 'latency_budget'::text) = (latency_threshold_ms IS NOT NULL))),
    CONSTRAINT slos_latency_threshold_ms_check CHECK (((latency_threshold_ms IS NULL) OR (latency_threshold_ms > 0))),
    CONSTRAINT slos_min_runs_for_alert_check CHECK ((min_runs_for_alert >= 1)),
    CONSTRAINT slos_sli_kind_check CHECK ((sli_kind = ANY (ARRAY['availability'::text, 'latency_budget'::text]))),
    CONSTRAINT slos_target_pct_check CHECK (((target_pct > (0.0)::double precision) AND (target_pct < (100.0)::double precision))),
    CONSTRAINT slos_window_days_check CHECK (((window_days >= 1) AND (window_days <= 90)))
);

-- Constraints

ALTER TABLE ONLY artifact_expiry
    ADD CONSTRAINT artifact_expiry_pkey PRIMARY KEY (key);

ALTER TABLE ONLY change_event_sources
    ADD CONSTRAINT change_event_sources_pkey PRIMARY KEY (id);

ALTER TABLE ONLY change_events
    ADD CONSTRAINT change_events_pkey PRIMARY KEY (id);

ALTER TABLE ONLY check_metrics_hourly
    ADD CONSTRAINT check_metrics_hourly_pkey PRIMARY KEY (check_id, name, hour, location_id);

ALTER TABLE ONLY check_stats_hourly
    ADD CONSTRAINT check_stats_hourly_pkey PRIMARY KEY (check_id, hour, location_id);

ALTER TABLE ONLY check_unjudged_hourly
    ADD CONSTRAINT check_unjudged_hourly_pkey PRIMARY KEY (check_id, hour, location_id);

ALTER TABLE ONLY check_vitals_hourly
    ADD CONSTRAINT check_vitals_hourly_pkey PRIMARY KEY (check_id, hour, location_id);

ALTER TABLE ONLY run_compaction_changes
    ADD CONSTRAINT run_compaction_changes_pkey PRIMARY KEY (source, id);

ALTER TABLE ONLY run_compactions
    ADD CONSTRAINT run_compactions_pkey PRIMARY KEY (target);

ALTER TABLE ONLY runs
    ADD CONSTRAINT runs_pkey PRIMARY KEY (id);

ALTER TABLE ONLY slo_alert_states
    ADD CONSTRAINT slo_alert_states_pkey PRIMARY KEY (slo_id, rule_name);

ALTER TABLE ONLY slos
    ADD CONSTRAINT slos_pkey PRIMARY KEY (id);

-- Functions

CREATE FUNCTION check_status(check_id uuid, enabled boolean) RETURNS text
    LANGUAGE sql STABLE
    AS $$
  SELECT CASE
    WHEN NOT enabled THEN 'paused'
    ELSE (SELECT CASE
                   WHEN bool_or(s.status IN ('failed', 'error')) THEN 'failing'
                   WHEN bool_or(s.status = 'degraded') THEN 'degraded'
                   WHEN count(*) = 0 THEN 'pending'
                   ELSE 'passing'
                 END
          FROM check_state s WHERE s.check_id = check_status.check_id)
  END
$$;

CREATE FUNCTION complete_run_rollups(only_check uuid, from_at timestamp with time zone, to_at timestamp with time zone) RETURNS integer
    LANGUAGE plpgsql
    AS $_$
DECLARE
  unjudged integer;
  vitals integer;
  scope text;
BEGIN
  -- Planned for each call: one check's runs are read through its index,
  -- every check's through the ids of the hours asked for.
  scope := CASE WHEN only_check IS NULL THEN 'true' ELSE 'r.check_id = $3' END;
  EXECUTE format($q$
  WITH raw AS (
    SELECT r.check_id, r.location_id, date_trunc('hour', r.started_at) AS hour,
           count(*)::integer AS runs, sum(r.duration_ms)::bigint AS duration_sum
    FROM runs r
    -- A run's id is taken when it is recorded, after it started, give or
    -- take a runner's clock.
    WHERE r.id >= uuid_floor($1 - interval '1 day') AND r.id < uuid_floor($2 + interval '1 day')
      AND r.started_at >= $1 AND r.started_at < $2 AND r.location_id IS NOT NULL
      AND %s
    GROUP BY 1, 2, 3
  ), short AS (
    SELECT raw.check_id, raw.location_id, raw.hour, raw.runs - coalesce(s.runs, 0) AS runs,
           raw.duration_sum - coalesce(s.duration_sum, 0) AS duration_sum
    FROM raw
    LEFT JOIN check_stats_hourly s
      ON s.check_id = raw.check_id AND s.location_id = raw.location_id AND s.hour = raw.hour
    LEFT JOIN check_unjudged_hourly u
      ON u.check_id = raw.check_id AND u.location_id = raw.location_id AND u.hour = raw.hour
    WHERE raw.runs > coalesce(s.runs, 0) + coalesce(u.runs, 0)
      AND EXISTS (SELECT 1 FROM checks c WHERE c.id = raw.check_id)
  )
  INSERT INTO check_unjudged_hourly (check_id, location_id, hour, runs, duration_sum)
  SELECT check_id, location_id, hour, runs, duration_sum FROM short
  ON CONFLICT (check_id, hour, location_id) DO UPDATE SET
    runs = EXCLUDED.runs, duration_sum = EXCLUDED.duration_sum
  $q$, scope) USING from_at, to_at, only_check;
  GET DIAGNOSTICS unjudged = ROW_COUNT;

  EXECUTE format($q$
  WITH raw AS (
    SELECT r.check_id, r.location_id, date_trunc('hour', r.started_at) AS hour, count(*)::integer AS samples,
           count(v.lcp)::integer AS lcp_samples, coalesce(sum(v.lcp), 0) AS lcp_sum,
           count(v.fcp)::integer AS fcp_samples, coalesce(sum(v.fcp), 0) AS fcp_sum,
           count(v.cls)::integer AS cls_samples, coalesce(sum(v.cls), 0) AS cls_sum,
           count(v.ttfb)::integer AS ttfb_samples, coalesce(sum(v.ttfb), 0) AS ttfb_sum,
           count(v.load)::integer AS load_samples, coalesce(sum(v.load), 0) AS load_sum,
           coalesce(sum(v.requests), 0)::bigint AS requests_sum, coalesce(sum(v.transfer), 0)::bigint AS transfer_sum
    FROM runs r
    CROSS JOIN LATERAL (
      SELECT (r.detail->'webVitals'->>'lcpMs')::float8 AS lcp, (r.detail->'webVitals'->>'fcpMs')::float8 AS fcp,
             (r.detail->'webVitals'->>'cls')::float8 AS cls, (r.detail->'webVitals'->>'ttfbMs')::float8 AS ttfb,
             (r.detail->'webVitals'->>'loadMs')::float8 AS load,
             coalesce((r.detail->'webVitals'->>'requests')::bigint, 0) AS requests,
             coalesce((r.detail->'webVitals'->>'transferBytes')::bigint, 0) AS transfer
    ) v
    WHERE r.id >= uuid_floor($1 - interval '1 day') AND r.id < uuid_floor($2 + interval '1 day')
      AND r.started_at >= $1 AND r.started_at < $2 AND r.location_id IS NOT NULL
      AND %s
      AND jsonb_typeof(r.detail->'webVitals') = 'object'
    GROUP BY 1, 2, 3
  )
  INSERT INTO check_vitals_hourly (check_id, location_id, hour, samples, lcp_samples, lcp_sum, fcp_samples, fcp_sum,
                                   cls_samples, cls_sum, ttfb_samples, ttfb_sum, load_samples, load_sum,
                                   requests_sum, transfer_sum)
  SELECT raw.* FROM raw
  LEFT JOIN check_vitals_hourly h
    ON h.check_id = raw.check_id AND h.location_id = raw.location_id AND h.hour = raw.hour
  WHERE raw.samples > coalesce(h.samples, 0) AND EXISTS (SELECT 1 FROM checks c WHERE c.id = raw.check_id)
  ON CONFLICT (check_id, hour, location_id) DO UPDATE SET
    samples = EXCLUDED.samples, lcp_samples = EXCLUDED.lcp_samples, lcp_sum = EXCLUDED.lcp_sum,
    fcp_samples = EXCLUDED.fcp_samples, fcp_sum = EXCLUDED.fcp_sum, cls_samples = EXCLUDED.cls_samples,
    cls_sum = EXCLUDED.cls_sum, ttfb_samples = EXCLUDED.ttfb_samples, ttfb_sum = EXCLUDED.ttfb_sum,
    load_samples = EXCLUDED.load_samples, load_sum = EXCLUDED.load_sum, requests_sum = EXCLUDED.requests_sum,
    transfer_sum = EXCLUDED.transfer_sum
  $q$, scope) USING from_at, to_at, only_check;
  GET DIAGNOSTICS vitals = ROW_COUNT;
  RETURN unjudged + vitals;
END
$_$;

CREATE FUNCTION ensure_runs_partition(month date) RETURNS void
    LANGUAGE plpgsql
    AS $$
DECLARE
  start_month date := date_trunc('month', month);
  name text := 'runs_' || to_char(start_month, 'YYYY_MM');
BEGIN
  EXECUTE format(
    'CREATE TABLE IF NOT EXISTS %I PARTITION OF runs FOR VALUES FROM (%L) TO (%L)',
    name, uuid_floor(start_month), uuid_floor(start_month + interval '1 month'));
END
$$;

CREATE FUNCTION int_array_add(a integer[], b integer[]) RETURNS integer[]
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$
  SELECT CASE WHEN a IS NULL THEN b ELSE ARRAY(SELECT x + y FROM unnest(a, b) AS t(x, y)) END
$$;

CREATE FUNCTION note_run_change() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  INSERT INTO run_compaction_changes (source, id) VALUES (TG_TABLE_NAME, OLD.id) ON CONFLICT DO NOTHING;
  RETURN NULL;
END
$$;

-- Aggregates

CREATE AGGREGATE histogram_sum(integer[]) (
    SFUNC = int_array_add,
    STYPE = integer[],
    PARALLEL = safe
);

-- Indexes

CREATE INDEX artifact_expiry_due ON artifact_expiry USING btree (expires_at);

CREATE INDEX change_event_sources_project_idx ON change_event_sources USING btree (project_id, created_at DESC);

CREATE INDEX change_events_project_occurred_idx ON change_events USING btree (project_id, occurred_at DESC);

CREATE INDEX runs_check ON ONLY runs USING btree (check_id, id DESC);

CREATE INDEX runs_org ON ONLY runs USING btree (org_id, id DESC);

CREATE INDEX runs_runner ON ONLY runs USING btree (runner_id, id DESC) WHERE (runner_id IS NOT NULL);

CREATE INDEX runs_kept ON ONLY runs USING btree (id) WHERE (keep OR (status = ANY (ARRAY['failed'::text, 'error'::text])) OR flaky);

CREATE INDEX slos_project_idx ON slos USING btree (project_id, enabled, created_at DESC);

CREATE INDEX slos_due ON slos USING btree (COALESCE(last_evaluated_at, '-infinity'::timestamp with time zone)) WHERE enabled;

-- Foreign Keys

ALTER TABLE ONLY change_event_sources
    ADD CONSTRAINT change_event_sources_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY change_event_sources
    ADD CONSTRAINT change_event_sources_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY change_events
    ADD CONSTRAINT change_events_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY change_events
    ADD CONSTRAINT change_events_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY check_metrics_hourly
    ADD CONSTRAINT check_metrics_hourly_check_id_fkey FOREIGN KEY (check_id) REFERENCES checks(id) ON DELETE CASCADE;

ALTER TABLE ONLY check_metrics_hourly
    ADD CONSTRAINT check_metrics_hourly_location_id_fkey FOREIGN KEY (location_id) REFERENCES locations(id) ON DELETE CASCADE;

ALTER TABLE ONLY check_stats_hourly
    ADD CONSTRAINT check_stats_hourly_check_id_fkey FOREIGN KEY (check_id) REFERENCES checks(id) ON DELETE CASCADE;

ALTER TABLE ONLY check_stats_hourly
    ADD CONSTRAINT check_stats_hourly_location_id_fkey FOREIGN KEY (location_id) REFERENCES locations(id) DEFERRABLE INITIALLY DEFERRED;

ALTER TABLE ONLY check_unjudged_hourly
    ADD CONSTRAINT check_unjudged_hourly_check_id_fkey FOREIGN KEY (check_id) REFERENCES checks(id) ON DELETE CASCADE;

ALTER TABLE ONLY check_unjudged_hourly
    ADD CONSTRAINT check_unjudged_hourly_location_id_fkey FOREIGN KEY (location_id) REFERENCES locations(id) DEFERRABLE INITIALLY DEFERRED;

ALTER TABLE ONLY check_vitals_hourly
    ADD CONSTRAINT check_vitals_hourly_check_id_fkey FOREIGN KEY (check_id) REFERENCES checks(id) ON DELETE CASCADE;

ALTER TABLE ONLY check_vitals_hourly
    ADD CONSTRAINT check_vitals_hourly_location_id_fkey FOREIGN KEY (location_id) REFERENCES locations(id) DEFERRABLE INITIALLY DEFERRED;

ALTER TABLE ONLY slo_alert_states
    ADD CONSTRAINT slo_alert_states_slo_id_fkey FOREIGN KEY (slo_id) REFERENCES slos(id) ON DELETE CASCADE;

ALTER TABLE ONLY slos
    ADD CONSTRAINT slos_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY slos
    ADD CONSTRAINT slos_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

-- Views

CREATE VIEW check_history_export AS
 SELECT h.check_id,
    'run_hour'::text AS kind,
    to_jsonb(h.*) AS hour
   FROM check_stats_hourly h
UNION ALL
 SELECT u.check_id,
    'unjudged_run_hour'::text AS kind,
    to_jsonb(u.*) AS hour
   FROM check_unjudged_hourly u
UNION ALL
 SELECT v.check_id,
    'vitals_hour'::text AS kind,
    to_jsonb(v.*) AS hour
   FROM check_vitals_hourly v
UNION ALL
 SELECT m.check_id,
    'metric_hour'::text AS kind,
    to_jsonb(m.*) AS hour
   FROM check_metrics_hourly m;

-- Seed Data

SELECT ensure_runs_partition((now() + make_interval(months => m))::date)
FROM generate_series(-1, 2) AS m;
