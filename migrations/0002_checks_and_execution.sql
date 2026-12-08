-- v0.1.0 baseline (2/6): locations, runners, tunnels, environments, secrets, checks, schedules, and job queue.

-- Tables

CREATE TABLE browser_files (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    kind text NOT NULL,
    name text NOT NULL,
    ciphertext bytea NOT NULL,
    size integer NOT NULL,
    summary jsonb DEFAULT '{}'::jsonb NOT NULL,
    created_by uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT browser_files_kind_check CHECK ((kind = ANY (ARRAY['storage_state'::text, 'har'::text]))),
    CONSTRAINT browser_files_size_check CHECK ((size >= 0))
);

CREATE TABLE capture_state (
    check_id uuid NOT NULL,
    location_id uuid NOT NULL,
    kept_failures integer DEFAULT 0 NOT NULL,
    last_kept_failure_at timestamp with time zone,
    last_baseline_at timestamp with time zone
);

CREATE TABLE check_locations (
    check_id uuid NOT NULL,
    location_id uuid NOT NULL
);

CREATE TABLE check_state (
    check_id uuid NOT NULL,
    location_id uuid NOT NULL,
    status text NOT NULL,
    consecutive_failures integer DEFAULT 0 NOT NULL,
    consecutive_passes integer DEFAULT 0 NOT NULL,
    last_run_id uuid NOT NULL,
    last_run_at timestamp with time zone NOT NULL,
    last_duration_ms integer NOT NULL
);

CREATE TABLE check_versions (
    check_id uuid NOT NULL,
    version integer NOT NULL,
    definition jsonb NOT NULL,
    actor_user uuid,
    actor_key uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE checks (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    name text NOT NULL,
    kind text NOT NULL,
    config jsonb NOT NULL,
    enabled boolean DEFAULT true NOT NULL,
    interval_seconds integer NOT NULL,
    timeout_ms integer NOT NULL,
    retries smallint DEFAULT 0 NOT NULL,
    degraded_ms integer,
    failure_threshold smallint DEFAULT 1 NOT NULL,
    recovery_threshold smallint DEFAULT 1 NOT NULL,
    tags text[] DEFAULT '{}'::text[] NOT NULL,
    muted_until timestamp with time zone,
    ping_token text,
    key text,
    version integer DEFAULT 1 NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    retry_delay_seconds integer DEFAULT 0 NOT NULL,
    retry_backoff text DEFAULT 'fixed'::text NOT NULL,
    location_quorum smallint DEFAULT 1 NOT NULL,
    run_strategy text DEFAULT 'parallel'::text NOT NULL,
    severity text DEFAULT 'major'::text NOT NULL,
    retry_elsewhere boolean DEFAULT false NOT NULL,
    muted_by_user uuid,
    muted_by_key uuid,
    mute_reason text,
    environment_id uuid,
    variables jsonb DEFAULT '{}'::jsonb NOT NULL,
    tunnel_id uuid,
    runner_labels text[] DEFAULT '{}'::text[] NOT NULL,
    paused_with_project boolean DEFAULT false NOT NULL,
    reads text[] DEFAULT '{}'::text[] NOT NULL,
    CONSTRAINT checks_failure_threshold_check CHECK (((failure_threshold >= 1) AND (failure_threshold <= 10))),
    CONSTRAINT checks_interval_seconds_check CHECK ((interval_seconds >= 10)),
    CONSTRAINT checks_key_check CHECK ((key ~ '^[a-z0-9][a-z0-9_-]{0,62}$'::text)),
    CONSTRAINT checks_kind_check CHECK ((kind = ANY (ARRAY['http'::text, 'tcp'::text, 'browser'::text, 'performance'::text, 'heartbeat'::text, 'dns'::text, 'ssl'::text, 'multistep'::text, 'accessibility'::text, 'audit'::text, 'heap'::text, 'mcp'::text, 'llm'::text, 'webmcp'::text]))),
    CONSTRAINT checks_location_quorum_check CHECK (((location_quorum >= 1) AND (location_quorum <= 50))),
    CONSTRAINT checks_recovery_threshold_check CHECK (((recovery_threshold >= 1) AND (recovery_threshold <= 10))),
    CONSTRAINT checks_retries_check CHECK (((retries >= 0) AND (retries <= 3))),
    CONSTRAINT checks_retry_backoff_check CHECK ((retry_backoff = ANY (ARRAY['fixed'::text, 'linear'::text, 'exponential'::text]))),
    CONSTRAINT checks_retry_delay_seconds_check CHECK (((retry_delay_seconds >= 0) AND (retry_delay_seconds <= 600))),
    CONSTRAINT checks_run_strategy_check CHECK ((run_strategy = ANY (ARRAY['parallel'::text, 'round_robin'::text]))),
    CONSTRAINT checks_runner_labels_check CHECK ((cardinality(runner_labels) <= 32)),
    CONSTRAINT checks_severity_check CHECK ((severity = ANY (ARRAY['critical'::text, 'major'::text, 'minor'::text]))),
    CONSTRAINT checks_timeout_ms_check CHECK (((timeout_ms >= 1000) AND (timeout_ms <= 600000))),
    CONSTRAINT checks_variables_check CHECK ((jsonb_typeof(variables) = 'object'::text))
);

CREATE TABLE environments (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    name text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT environments_name_check CHECK ((name ~ '^[a-z0-9][a-z0-9_-]{0,62}$'::text))
);

CREATE TABLE heartbeat_deadlines (
    check_id uuid NOT NULL,
    deadline_at timestamp with time zone NOT NULL,
    last_ping_at timestamp with time zone
);

CREATE TABLE jobs (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    check_id uuid,
    location_id uuid NOT NULL,
    kind text DEFAULT 'run'::text NOT NULL,
    trigger text DEFAULT 'schedule'::text NOT NULL,
    status text DEFAULT 'queued'::text NOT NULL,
    payload jsonb,
    attempt smallint DEFAULT 0 NOT NULL,
    scheduled_at timestamp with time zone DEFAULT now() NOT NULL,
    leased_at timestamp with time zone,
    lease_until timestamp with time zone,
    runner_id uuid,
    result jsonb,
    created_by uuid,
    retry_of uuid,
    batch_id uuid,
    progress jsonb,
    judged_location_id uuid,
    browser_session_id uuid,
    resource text NOT NULL,
    browser text,
    labels text[] DEFAULT '{}'::text[] NOT NULL,
    isolation text DEFAULT 'process'::text NOT NULL,
    priority smallint NOT NULL,
    deadline timestamp with time zone,
    delivery smallint DEFAULT 0 NOT NULL,
    token_hash bytea,
    suite_unit_id uuid,
    finished_at timestamp with time zone,
    platform_error boolean DEFAULT false NOT NULL,
    metered_at timestamp with time zone,
    tunnel_id uuid,
    browsers text[] DEFAULT '{}'::text[] NOT NULL,
    project_id uuid NOT NULL,
    readings jsonb,
    run_id uuid,
    CONSTRAINT jobs_browser_check CHECK ((browser = ANY (ARRAY['chromium'::text, 'firefox'::text, 'webkit'::text, 'lightpanda'::text]))),
    CONSTRAINT jobs_isolation_check CHECK ((isolation = ANY (ARRAY['process'::text, 'sandbox'::text]))),
    CONSTRAINT jobs_kind_check CHECK ((kind = ANY (ARRAY['run'::text, 'trial'::text, 'session'::text, 'suite'::text, 'listing'::text]))),
    CONSTRAINT jobs_resource_check CHECK ((resource = ANY (ARRAY['cpu'::text, 'browser'::text]))),
    CONSTRAINT jobs_status_check CHECK ((status = ANY (ARRAY['queued'::text, 'offered'::text, 'leased'::text, 'done'::text, 'cancelled'::text]))),
    CONSTRAINT jobs_trigger_check CHECK ((trigger = ANY (ARRAY['schedule'::text, 'manual'::text, 'api'::text, 'retry'::text, 'draft'::text])))
);

CREATE TABLE location_keys (
    id uuid DEFAULT uuidv7() NOT NULL,
    location_id uuid NOT NULL,
    name text NOT NULL,
    token_hash bytea NOT NULL,
    last_four text NOT NULL,
    labels text[] DEFAULT '{}'::text[] NOT NULL,
    created_by uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    last_used_at timestamp with time zone,
    expires_at timestamp with time zone,
    revoked_at timestamp with time zone
);

CREATE TABLE location_projects (
    location_id uuid NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE locations (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid,
    slug text NOT NULL,
    name text NOT NULL,
    region text DEFAULT ''::text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    tls jsonb DEFAULT '{}'::jsonb NOT NULL,
    offline_alert_minutes integer DEFAULT 10,
    offline_alerted_at timestamp with time zone,
    minimum_schedule jsonb DEFAULT '{"windows": [], "timezone": "UTC"}'::jsonb NOT NULL,
    isolation text DEFAULT 'process'::text NOT NULL,
    paused_at timestamp with time zone,
    deleted_at timestamp with time zone,
    max_running integer,
    all_projects boolean DEFAULT true NOT NULL,
    reads text[] DEFAULT '{}'::text[] NOT NULL,
    CONSTRAINT locations_isolation_check CHECK ((isolation = ANY (ARRAY['process'::text, 'sandbox'::text]))),
    CONSTRAINT locations_max_running_check CHECK (((max_running >= 1) AND (max_running <= 100000))),
    CONSTRAINT locations_offline_alert_minutes_check CHECK (((offline_alert_minutes >= 2) AND (offline_alert_minutes <= 1440))),
    CONSTRAINT locations_public_sandbox CHECK (((org_id IS NOT NULL) OR (isolation = 'sandbox'::text) OR (slug = 'local'::text) OR (id = '00000000-0000-0000-0000-000000000001'::uuid))),
    CONSTRAINT locations_shared_all_projects CHECK ((all_projects OR (org_id IS NOT NULL)))
);

CREATE TABLE runner_connections (
    id uuid DEFAULT uuidv7() NOT NULL,
    runner_id uuid NOT NULL,
    connected_at timestamp with time zone DEFAULT now() NOT NULL,
    disconnected_at timestamp with time zone,
    version text
);

CREATE TABLE runners (
    id uuid DEFAULT uuidv7() NOT NULL,
    location_id uuid NOT NULL,
    name text NOT NULL,
    token_hash bytea,
    version text,
    capacity integer DEFAULT 0 NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    last_seen_at timestamp with time zone,
    revoked_at timestamp with time zone,
    ferridriver_version text,
    browsers jsonb DEFAULT '[]'::jsonb NOT NULL,
    slots integer DEFAULT 0 NOT NULL,
    in_flight integer DEFAULT 0 NOT NULL,
    version_checked text,
    capabilities jsonb,
    protocol smallint DEFAULT 1 NOT NULL,
    paused_at timestamp with time zone,
    key_id uuid,
    instance uuid,
    hostname text,
    session_hash bytea,
    session_expires_at timestamp with time zone,
    previous_session_hash bytea,
    previous_session_expires_at timestamp with time zone,
    drain_at timestamp with time zone,
    goodbye_at timestamp with time zone,
    capabilities_changed_at timestamp with time zone,
    wland_available boolean GENERATED ALWAYS AS ((COALESCE((capabilities ->> 'wlandr'::text), ''::text) <> ''::text)) STORED,
    CONSTRAINT runners_credential CHECK (((token_hash IS NOT NULL) OR (instance IS NOT NULL)))
);

CREATE TABLE schedules (
    check_id uuid NOT NULL,
    location_id uuid NOT NULL,
    next_run_at timestamp with time zone NOT NULL
);

CREATE TABLE secret_store_projects (
    store_id uuid NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE secret_stores (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    name text NOT NULL,
    provider text NOT NULL,
    config jsonb NOT NULL,
    credential bytea,
    cache_seconds integer DEFAULT 300 NOT NULL,
    last_fetch_at timestamp with time zone,
    last_error text,
    last_error_at timestamp with time zone,
    created_by uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    tunnel_id uuid,
    ca_certificate text,
    CONSTRAINT secret_stores_ca_certificate_check CHECK ((char_length(ca_certificate) <= 65536)),
    CONSTRAINT secret_stores_cache_seconds_check CHECK (((cache_seconds >= 0) AND (cache_seconds <= 3600))),
    CONSTRAINT secret_stores_name_check CHECK ((name ~ '^[a-z0-9][a-z0-9_-]{0,62}$'::text)),
    CONSTRAINT secret_stores_provider_check CHECK ((provider = ANY (ARRAY['vault'::text, 'aws'::text, 'gcp'::text, 'azure'::text, 'onepassword'::text])))
);

CREATE TABLE tunnel_agent_sessions (
    id uuid DEFAULT uuidv7() NOT NULL,
    tunnel_id uuid NOT NULL,
    agent_id uuid NOT NULL,
    key_id uuid,
    hostname text,
    version text,
    address text,
    name_given text,
    sockets_wanted smallint NOT NULL,
    allowlist text[],
    protocol smallint NOT NULL,
    connected_at timestamp with time zone DEFAULT now() NOT NULL,
    last_seen_at timestamp with time zone DEFAULT now() NOT NULL,
    disconnected_at timestamp with time zone,
    reason text,
    CONSTRAINT tunnel_agent_sessions_check CHECK (((disconnected_at IS NULL) = (reason IS NULL))),
    CONSTRAINT tunnel_agent_sessions_reason_check CHECK ((reason = ANY (ARRAY['goodbye'::text, 'lost'::text, 'kicked'::text, 'key_revoked'::text])))
);

CREATE TABLE tunnel_agents (
    id uuid DEFAULT uuidv7() NOT NULL,
    tunnel_id uuid NOT NULL,
    agent_id uuid NOT NULL,
    connection smallint NOT NULL,
    hostname text,
    version text,
    address text,
    replica uuid NOT NULL,
    relay_url text,
    connected_at timestamp with time zone DEFAULT now() NOT NULL,
    seen_at timestamp with time zone DEFAULT now() NOT NULL,
    key_id uuid
);

CREATE TABLE tunnel_keys (
    id uuid DEFAULT uuidv7() NOT NULL,
    tunnel_id uuid NOT NULL,
    name text NOT NULL,
    token_hash bytea NOT NULL,
    last_four text NOT NULL,
    created_by uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    last_used_at timestamp with time zone,
    expires_at timestamp with time zone,
    revoked_at timestamp with time zone
);

CREATE TABLE tunnel_streams (
    tunnel_id uuid NOT NULL,
    job_id uuid NOT NULL,
    job_kind text NOT NULL,
    check_id uuid,
    suite_run_id uuid,
    session_id uuid,
    host text NOT NULL,
    port integer NOT NULL,
    outcome text NOT NULL,
    streams integer NOT NULL,
    bytes_up bigint NOT NULL,
    bytes_down bigint NOT NULL,
    duration_ms bigint NOT NULL,
    max_duration_ms integer NOT NULL,
    error text,
    first_at timestamp with time zone NOT NULL,
    last_at timestamp with time zone NOT NULL,
    id uuid DEFAULT uuidv7() NOT NULL,
    CONSTRAINT tunnel_streams_outcome_check CHECK ((outcome = ANY (ARRAY['ok'::text, 'refused'::text, 'unreachable'::text, 'no_agent'::text, 'timeout'::text])))
);

CREATE TABLE tunnels (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    name text NOT NULL,
    allowlist text[] DEFAULT '{}'::text[] NOT NULL,
    ephemeral boolean DEFAULT false NOT NULL,
    created_by uuid,
    api_key_id uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    closed_at timestamp with time zone,
    description text DEFAULT ''::text NOT NULL,
    offline_alert_minutes integer DEFAULT 5,
    offline_alerted_at timestamp with time zone,
    last_connected_at timestamp with time zone,
    CONSTRAINT tunnels_check CHECK (((closed_at IS NULL) OR ephemeral)),
    CONSTRAINT tunnels_offline_alert_minutes_check CHECK (((offline_alert_minutes >= 1) AND (offline_alert_minutes <= 1440)))
);

CREATE TABLE variable_versions (
    variable_id uuid NOT NULL,
    version integer NOT NULL,
    kind text NOT NULL,
    value text,
    ciphertext bytea,
    set_by_user uuid,
    set_by_key uuid,
    set_at timestamp with time zone DEFAULT now() NOT NULL,
    superseded_at timestamp with time zone,
    store_id uuid,
    reference text,
    CONSTRAINT variable_versions_kind_check CHECK ((kind = ANY (ARRAY['plain'::text, 'secret'::text])))
);

CREATE TABLE variables (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid,
    environment_id uuid,
    name text NOT NULL,
    value text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    kind text NOT NULL,
    ciphertext bytea,
    version integer DEFAULT 1 NOT NULL,
    last_used_at timestamp with time zone,
    store_id uuid,
    reference text,
    CONSTRAINT variables_check CHECK (((environment_id IS NULL) OR (project_id IS NOT NULL))),
    CONSTRAINT variables_holds_its_kind CHECK ((((kind = 'plain'::text) AND (value IS NOT NULL) AND (ciphertext IS NULL) AND (store_id IS NULL) AND (reference IS NULL)) OR ((kind = 'secret'::text) AND (value IS NULL) AND (((ciphertext IS NOT NULL) AND (store_id IS NULL) AND (reference IS NULL)) OR ((ciphertext IS NULL) AND (store_id IS NOT NULL) AND (reference IS NOT NULL)))))),
    CONSTRAINT variables_kind_check CHECK ((kind = ANY (ARRAY['plain'::text, 'secret'::text]))),
    CONSTRAINT variables_name_check CHECK ((name ~ '^[A-Z_][A-Z0-9_]{0,63}$'::text)),
    CONSTRAINT variables_reference_check CHECK (((char_length(reference) >= 1) AND (char_length(reference) <= 512))),
    CONSTRAINT variables_value_check CHECK ((octet_length(value) <= 16384)),
    CONSTRAINT variables_version_check CHECK ((version > 0))
);

-- Constraints

ALTER TABLE ONLY browser_files
    ADD CONSTRAINT browser_files_pkey PRIMARY KEY (id);

ALTER TABLE ONLY browser_files
    ADD CONSTRAINT browser_files_project_id_kind_name_key UNIQUE (project_id, kind, name);

ALTER TABLE ONLY capture_state
    ADD CONSTRAINT capture_state_pkey PRIMARY KEY (check_id, location_id);

ALTER TABLE ONLY check_locations
    ADD CONSTRAINT check_locations_pkey PRIMARY KEY (check_id, location_id);

ALTER TABLE ONLY check_state
    ADD CONSTRAINT check_state_pkey PRIMARY KEY (check_id, location_id);

ALTER TABLE ONLY check_versions
    ADD CONSTRAINT check_versions_pkey PRIMARY KEY (check_id, version);

ALTER TABLE ONLY checks
    ADD CONSTRAINT checks_ping_token_key UNIQUE (ping_token);

ALTER TABLE ONLY checks
    ADD CONSTRAINT checks_pkey PRIMARY KEY (id);

ALTER TABLE ONLY environments
    ADD CONSTRAINT environments_pkey PRIMARY KEY (id);

ALTER TABLE ONLY environments
    ADD CONSTRAINT environments_project_id_id_key UNIQUE (project_id, id);

ALTER TABLE ONLY environments
    ADD CONSTRAINT environments_project_id_name_key UNIQUE (project_id, name);

ALTER TABLE ONLY heartbeat_deadlines
    ADD CONSTRAINT heartbeat_deadlines_pkey PRIMARY KEY (check_id);

ALTER TABLE ONLY jobs
    ADD CONSTRAINT jobs_pkey PRIMARY KEY (id);

ALTER TABLE ONLY location_keys
    ADD CONSTRAINT location_keys_pkey PRIMARY KEY (id);

ALTER TABLE ONLY location_keys
    ADD CONSTRAINT location_keys_token_hash_key UNIQUE (token_hash);

ALTER TABLE ONLY location_projects
    ADD CONSTRAINT location_projects_pkey PRIMARY KEY (location_id, project_id);

ALTER TABLE ONLY locations
    ADD CONSTRAINT locations_org_id_id_key UNIQUE (org_id, id);

ALTER TABLE ONLY locations
    ADD CONSTRAINT locations_pkey PRIMARY KEY (id);

ALTER TABLE ONLY runner_connections
    ADD CONSTRAINT runner_connections_pkey PRIMARY KEY (id);

ALTER TABLE ONLY runners
    ADD CONSTRAINT runners_pkey PRIMARY KEY (id);

ALTER TABLE ONLY runners
    ADD CONSTRAINT runners_previous_session_hash_key UNIQUE (previous_session_hash);

ALTER TABLE ONLY runners
    ADD CONSTRAINT runners_session_hash_key UNIQUE (session_hash);

ALTER TABLE ONLY runners
    ADD CONSTRAINT runners_token_hash_key UNIQUE (token_hash);

ALTER TABLE ONLY schedules
    ADD CONSTRAINT schedules_pkey PRIMARY KEY (check_id, location_id);

ALTER TABLE ONLY secret_store_projects
    ADD CONSTRAINT secret_store_projects_pkey PRIMARY KEY (store_id, project_id);

ALTER TABLE ONLY secret_stores
    ADD CONSTRAINT secret_stores_org_id_id_key UNIQUE (org_id, id);

ALTER TABLE ONLY secret_stores
    ADD CONSTRAINT secret_stores_org_id_name_key UNIQUE (org_id, name);

ALTER TABLE ONLY secret_stores
    ADD CONSTRAINT secret_stores_pkey PRIMARY KEY (id);

ALTER TABLE ONLY tunnel_agent_sessions
    ADD CONSTRAINT tunnel_agent_sessions_pkey PRIMARY KEY (id);

ALTER TABLE ONLY tunnel_agent_sessions
    ADD CONSTRAINT tunnel_agent_sessions_tunnel_id_agent_id_key UNIQUE (tunnel_id, agent_id);

ALTER TABLE ONLY tunnel_agents
    ADD CONSTRAINT tunnel_agents_pkey PRIMARY KEY (id);

ALTER TABLE ONLY tunnel_keys
    ADD CONSTRAINT tunnel_keys_pkey PRIMARY KEY (id);

ALTER TABLE ONLY tunnel_keys
    ADD CONSTRAINT tunnel_keys_token_hash_key UNIQUE (token_hash);

ALTER TABLE ONLY tunnel_streams
    ADD CONSTRAINT tunnel_streams_pkey PRIMARY KEY (tunnel_id, job_id, host, port, outcome);

ALTER TABLE ONLY tunnels
    ADD CONSTRAINT tunnels_pkey PRIMARY KEY (id);

ALTER TABLE ONLY tunnels
    ADD CONSTRAINT tunnels_project_id_id_key UNIQUE (project_id, id);

ALTER TABLE ONLY variable_versions
    ADD CONSTRAINT variable_versions_pkey PRIMARY KEY (variable_id, version);

ALTER TABLE ONLY variables
    ADD CONSTRAINT variables_pkey PRIMARY KEY (id);

-- Functions

CREATE FUNCTION check_definition(c checks) RETURNS jsonb
    LANGUAGE sql STABLE
    AS $$
  SELECT jsonb_build_object(
    'projectId', c.project_id,
    'environmentId', c.environment_id,
    'tunnelId', c.tunnel_id,
    'name', c.name,
    'kind', c.kind,
    'config', c.config,
    'variables', c.variables,
    'enabled', c.enabled,
    'intervalSeconds', c.interval_seconds,
    'timeoutMs', c.timeout_ms,
    'retries', c.retries,
    'retryDelaySeconds', c.retry_delay_seconds,
    'retryBackoff', c.retry_backoff,
    'retryElsewhere', c.retry_elsewhere,
    'degradedMs', c.degraded_ms,
    'failureThreshold', c.failure_threshold,
    'recoveryThreshold', c.recovery_threshold,
    'locationQuorum', c.location_quorum,
    'runStrategy', c.run_strategy,
    'severity', c.severity,
    'tags', to_jsonb(c.tags),
    'locations', coalesce(
      (SELECT jsonb_agg(location_id ORDER BY location_id) FROM check_locations
       WHERE check_id = c.id AND location_id <> '00000000-0000-0000-0000-000000000001'),
      '[]'::jsonb))
  -- Only when set, so versions saved before labels existed do not differ
  -- from the next one by an empty list.
  || CASE WHEN cardinality(c.runner_labels) > 0
          THEN jsonb_build_object('runnerLabels', to_jsonb(c.runner_labels)) ELSE '{}'::jsonb END
$$;

CREATE FUNCTION check_status_rank(status text) RETURNS integer
    LANGUAGE sql IMMUTABLE
    AS $$
  SELECT CASE status WHEN 'failing' THEN 0 WHEN 'degraded' THEN 1 WHEN 'pending' THEN 2
                     WHEN 'passing' THEN 3 ELSE 4 END
$$;

CREATE FUNCTION held_at(location uuid) RETURNS TABLE(org_id uuid, n bigint, cpu bigint, browser bigint)
    LANGUAGE sql STABLE
    AS $$
  SELECT j.org_id, count(*),
         count(*) FILTER (WHERE j.resource = 'cpu' AND j.kind <> 'session'),
         count(*) FILTER (WHERE j.resource = 'browser' AND j.kind <> 'session')
  FROM jobs j
  WHERE j.location_id = location AND j.status IN ('offered', 'leased')
  GROUP BY j.org_id
$$;

CREATE FUNCTION job_browser(kind text, payload jsonb, check_kind text, check_config jsonb) RETURNS text
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$
  SELECT CASE
    WHEN kind = 'session' THEN coalesce(payload->>'browser', 'chromium')
    WHEN kind = 'suite' THEN coalesce(payload->>'browser', 'chromium')
    WHEN kind = 'run' AND check_kind = 'browser' THEN coalesce(check_config->>'browser', 'chromium')
    WHEN kind = 'run' AND check_kind IN ('performance', 'accessibility', 'audit', 'heap', 'webmcp') THEN 'chromium'
    WHEN kind = 'trial' AND payload->'config'->>'kind' = 'browser'
      THEN coalesce(payload->'config'->'config'->>'browser', 'chromium')
    WHEN kind = 'trial' AND payload->'config'->>'kind' IN ('performance', 'accessibility', 'audit', 'heap', 'webmcp') THEN 'chromium'
  END
$$;

CREATE FUNCTION job_browsers(kind text, payload jsonb, check_kind text, check_config jsonb) RETURNS text[]
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$
  SELECT ARRAY(SELECT jsonb_array_elements_text(CASE
    WHEN kind = 'run' AND check_kind = 'browser' AND jsonb_typeof(check_config->'browsers') = 'array'
      THEN check_config->'browsers'
    WHEN kind = 'trial' AND payload->'config'->>'kind' = 'browser'
         AND jsonb_typeof(payload->'config'->'config'->'browsers') = 'array'
      THEN payload->'config'->'config'->'browsers'
    ELSE '[]'::jsonb
  END))
$$;

CREATE FUNCTION job_finished() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  NEW.finished_at := now();
  RETURN NEW;
END $$;

CREATE FUNCTION job_matches(kind text, resource text, browser text, needed text[], labels text[], isolation text, kinds text[], browsers text[], carried text[], provides text, browser_slots boolean) RETURNS boolean
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$
  SELECT kind = ANY(kinds)
     AND (browser IS NULL OR browser = ANY(browsers))
     AND needed <@ browsers
     AND (resource <> 'browser' OR browser_slots)
     AND labels <@ carried
     AND (isolation = 'process' OR provides = 'sandbox')
$$;

CREATE FUNCTION job_priority(kind text, trigger text) RETURNS smallint
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$
  SELECT CASE
    WHEN kind = 'run' AND trigger IN ('schedule', 'retry') THEN 30
    WHEN kind = 'run' AND trigger = 'api' THEN 10
    WHEN kind = 'suite' THEN 10
    ELSE 20
  END::smallint
$$;

CREATE FUNCTION job_runs_customer_code(kind text, browser text) RETURNS boolean
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$
  SELECT kind IN ('suite', 'session', 'recording', 'listing')
      OR (kind IN ('run', 'trial') AND browser IS NOT NULL)
$$;

CREATE FUNCTION job_shape(kind text, browser text, browsers text[], labels text[], isolation text) RETURNS text
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$
  SELECT format('%L %L %L %L %L', kind, browser, browsers, labels, isolation)
$$;

CREATE FUNCTION job_withdrawn() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  IF OLD.runner_id IS NOT NULL THEN
    PERFORM pg_notify('fc_cancel', json_build_object('runner', OLD.runner_id, 'job', OLD.id)::text);
  END IF;
  RETURN NULL;
END $$;

CREATE FUNCTION location_grants(location uuid, project uuid) RETURNS boolean
    LANGUAGE sql STABLE
    AS $$
  SELECT EXISTS (
    SELECT 1 FROM locations l
    WHERE l.id = location
      AND (l.all_projects
           OR EXISTS (SELECT 1 FROM location_projects g WHERE g.location_id = l.id AND g.project_id = project)))
$$;

CREATE FUNCTION location_isolation() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  IF NEW.org_id IS NULL THEN
    NEW.isolation := 'sandbox';
  END IF;
  RETURN NEW;
END $$;

CREATE FUNCTION location_room(location uuid, wanted bigint) RETURNS bigint
    LANGUAGE sql STABLE
    AS $$
  SELECT coalesce(
    (SELECT least(wanted, greatest(l.max_running - (
               SELECT count(*) FROM jobs j WHERE j.location_id = location AND j.status IN ('offered', 'leased')), 0))
     FROM locations l WHERE l.id = location AND l.max_running IS NOT NULL),
    wanted)
$$;

CREATE FUNCTION pool_desired_minimum(schedule jsonb, moment timestamp with time zone) RETURNS integer
    LANGUAGE sql STABLE PARALLEL SAFE
    AS $$
  SELECT coalesce(max((w->>'workers')::int), 0)
  FROM (SELECT moment AT TIME ZONE coalesce(schedule->>'timezone', 'UTC') AS local) l,
       jsonb_array_elements(coalesce(schedule->'windows', '[]')) w
  WHERE w->'days' @> to_jsonb(extract(isodow FROM l.local)::int)
    AND l.local::time >= (w->>'start')::time
    AND (l.local::time < (w->>'end')::time OR (w->>'end') = '24:00')
$$;

CREATE FUNCTION queue_aging_at(status text, priority smallint, scheduled_at timestamp with time zone) RETURNS timestamp with time zone
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$
  SELECT CASE WHEN status = 'queued' AND priority < 30 THEN scheduled_at END
$$;

CREATE FUNCTION queue_deadline(status text, deadline timestamp with time zone) RETURNS timestamp with time zone
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$
  SELECT CASE WHEN status = 'queued' THEN deadline END
$$;

CREATE FUNCTION queue_open_at(status text, deadline timestamp with time zone, scheduled_at timestamp with time zone) RETURNS timestamp with time zone
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$
  SELECT CASE WHEN status = 'queued' AND deadline IS NULL THEN scheduled_at END
$$;

CREATE FUNCTION retry_location(retried_check uuid, failed_at uuid, judged_at uuid) RETURNS uuid
    LANGUAGE sql
    AS $$
  SELECT cl.location_id FROM check_locations cl JOIN locations l ON l.id = cl.location_id
  WHERE cl.check_id = retried_check AND cl.location_id <> failed_at AND l.paused_at IS NULL
    AND EXISTS (SELECT 1 FROM runners r
                WHERE r.location_id = cl.location_id AND r.revoked_at IS NULL
                  AND r.last_seen_at > now() - interval '2 minutes')
  ORDER BY cl.location_id = judged_at,
           EXISTS (SELECT 1 FROM check_state s
                   WHERE s.check_id = retried_check AND s.location_id = cl.location_id AND s.consecutive_failures > 0),
           random()
  LIMIT 1
$$;

CREATE FUNCTION variable_locations(variable uuid) RETURNS TABLE(location_id uuid)
    LANGUAGE sql STABLE
    AS $$
  SELECT l.id
  FROM variables v JOIN locations l ON l.org_id = v.org_id AND v.name = ANY(l.reads)
  WHERE v.id = variable AND v.project_id IS NULL AND l.deleted_at IS NULL
$$;

CREATE FUNCTION variable_rank(project_id uuid, environment_id uuid) RETURNS integer
    LANGUAGE sql IMMUTABLE
    AS $$
  SELECT CASE WHEN environment_id IS NOT NULL THEN 2 WHEN project_id IS NOT NULL THEN 1 ELSE 0 END
$$;

CREATE FUNCTION job_fits(capabilities jsonb, kind text, resource text, browser text, needed text[], labels text[], isolation text, unprobed_fits boolean) RETURNS boolean
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$
  SELECT job_matches(
    kind, resource,
    CASE WHEN unprobed_fits AND NOT coalesce((capabilities->>'browsersProbed')::boolean, false) THEN NULL
         ELSE browser END,
    CASE WHEN unprobed_fits AND NOT coalesce((capabilities->>'browsersProbed')::boolean, false) THEN '{}'
         ELSE needed END,
    labels, isolation,
    ARRAY(SELECT jsonb_array_elements_text(coalesce(capabilities->'kinds', '[]'))),
    ARRAY(SELECT b->>'name' FROM jsonb_array_elements(coalesce(capabilities->'browsers', '[]')) b),
    ARRAY(SELECT jsonb_array_elements_text(coalesce(capabilities->'labels', '[]'))),
    capabilities->>'isolation',
    coalesce((capabilities->'slots'->'browser'->>'total')::int, 0) > 0)
$$;

CREATE FUNCTION pool_admits(required text, kind text, browser text, provides text) RETURNS boolean
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$
  SELECT required = 'process' OR provides = 'sandbox' OR NOT job_runs_customer_code(kind, browser)
$$;

CREATE FUNCTION queue_waiting(location uuid, only_org uuid, most bigint) RETURNS TABLE(queued bigint)
    LANGUAGE sql STABLE
    AS $$
  SELECT count(*) FROM (
    (SELECT 1 FROM jobs j
     WHERE j.location_id = location AND queue_open_at(j.status, j.deadline, j.scheduled_at) <= now()
       AND (only_org IS NULL OR j.org_id = only_org)
     ORDER BY j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation), j.priority DESC,
              queue_open_at(j.status, j.deadline, j.scheduled_at)
     LIMIT (SELECT most))
    UNION ALL
    (SELECT 1 FROM jobs j
     WHERE j.location_id = location AND queue_deadline(j.status, j.deadline) > now() AND j.scheduled_at <= now()
       AND (only_org IS NULL OR j.org_id = only_org)
     ORDER BY j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation), j.priority DESC,
              queue_deadline(j.status, j.deadline)
     LIMIT (SELECT most))
    LIMIT (SELECT most)
  ) waiting
$$;

CREATE FUNCTION variable_users(variable uuid) RETURNS TABLE(check_id uuid)
    LANGUAGE sql STABLE
    AS $$
  SELECT c.id
  FROM variables v
  JOIN checks c ON c.org_id = v.org_id AND v.name = ANY(c.reads)
  JOIN projects p ON p.id = c.project_id AND p.deleted_at IS NULL
  WHERE v.id = variable
    AND NOT c.variables ? v.name
    AND (v.project_id IS NULL OR c.project_id = v.project_id)
    AND (v.environment_id IS NULL OR c.environment_id = v.environment_id)
    AND NOT EXISTS (
      SELECT 1 FROM variables o
      WHERE o.org_id = v.org_id AND o.name = v.name
        AND (o.project_id IS NULL OR o.project_id = c.project_id)
        AND (o.environment_id IS NULL OR o.environment_id = c.environment_id)
        AND variable_rank(o.project_id, o.environment_id) > variable_rank(v.project_id, v.environment_id))
$$;

CREATE FUNCTION claim_candidates(location uuid, only_org uuid, runner_kinds text[], runner_browsers text[], runner_labels text[], runner_isolation text, browser_slots boolean, browser_room bigint, room bigint, depth bigint, aging_seconds double precision) RETURNS TABLE(id uuid, org_id uuid, resource text, kind text, priority smallint, scheduled_at timestamp with time zone, due_by timestamp with time zone)
    LANGUAGE sql STABLE
    AS $$
  WITH RECURSIVE open_groups AS (
    (SELECT j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation) AS shape,
            j.kind, j.browser, j.browsers, j.labels, j.isolation
     FROM jobs j
     WHERE j.location_id = location AND queue_open_at(j.status, j.deadline, j.scheduled_at) IS NOT NULL
       AND (only_org IS NULL OR j.org_id = only_org)
     ORDER BY j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation)
     LIMIT (SELECT 1))
    UNION ALL
    SELECT n.* FROM open_groups g CROSS JOIN LATERAL (
      SELECT j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation) AS shape,
             j.kind, j.browser, j.browsers, j.labels, j.isolation
      FROM jobs j
      WHERE j.location_id = location AND queue_open_at(j.status, j.deadline, j.scheduled_at) IS NOT NULL
        AND (j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation))
            > (g.org_id, g.resource, g.shape)
        AND (only_org IS NULL OR j.org_id = only_org)
      ORDER BY j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation)
      LIMIT (SELECT 1)
    ) n
  ),
  live_groups AS (
    (SELECT j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation) AS shape,
            j.kind, j.browser, j.browsers, j.labels, j.isolation
     FROM jobs j
     WHERE j.location_id = location AND queue_deadline(j.status, j.deadline) IS NOT NULL
       AND (only_org IS NULL OR j.org_id = only_org)
     ORDER BY j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation)
     LIMIT (SELECT 1))
    UNION ALL
    SELECT n.* FROM live_groups g CROSS JOIN LATERAL (
      SELECT j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation) AS shape,
             j.kind, j.browser, j.browsers, j.labels, j.isolation
      FROM jobs j
      WHERE j.location_id = location AND queue_deadline(j.status, j.deadline) IS NOT NULL
        AND (j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation))
            > (g.org_id, g.resource, g.shape)
        AND (only_org IS NULL OR j.org_id = only_org)
      ORDER BY j.org_id, j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation)
      LIMIT (SELECT 1)
    ) n
  ),
  aging_groups AS (
    (SELECT j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation) AS shape,
            j.kind, j.browser, j.browsers, j.labels, j.isolation
     FROM jobs j
     WHERE j.location_id = location AND queue_aging_at(j.status, j.priority, j.scheduled_at) IS NOT NULL
     ORDER BY j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation)
     LIMIT (SELECT 1))
    UNION ALL
    SELECT n.* FROM aging_groups g CROSS JOIN LATERAL (
      SELECT j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation) AS shape,
             j.kind, j.browser, j.browsers, j.labels, j.isolation
      FROM jobs j
      WHERE j.location_id = location AND queue_aging_at(j.status, j.priority, j.scheduled_at) IS NOT NULL
        AND (j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation)) > (g.resource, g.shape)
      ORDER BY j.resource, job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation)
      LIMIT (SELECT 1)
    ) n
  ),
  resources (resource) AS (
    SELECT 'cpu' UNION ALL SELECT 'browser' WHERE browser_room > 0
  ),
  pool AS (
    SELECT l.isolation, l.all_projects FROM locations l WHERE l.id = location
  ),
  open_matched AS (
    SELECT g.org_id, g.resource, g.shape FROM open_groups g
    WHERE g.resource IN (SELECT resource FROM resources)
      AND job_matches(g.kind, g.resource, g.browser, g.browsers, g.labels, g.isolation,
                      runner_kinds, runner_browsers, runner_labels, runner_isolation, browser_slots)
      AND pool_admits((SELECT isolation FROM pool), g.kind, g.browser, runner_isolation)
  ),
  live_matched AS (
    SELECT g.org_id, g.resource, g.shape FROM live_groups g
    WHERE g.resource IN (SELECT resource FROM resources)
      AND job_matches(g.kind, g.resource, g.browser, g.browsers, g.labels, g.isolation,
                      runner_kinds, runner_browsers, runner_labels, runner_isolation, browser_slots)
      AND pool_admits((SELECT isolation FROM pool), g.kind, g.browser, runner_isolation)
  ),
  aging_matched AS (
    SELECT g.resource, g.shape FROM aging_groups g
    WHERE g.resource IN (SELECT resource FROM resources)
      AND job_matches(g.kind, g.resource, g.browser, g.browsers, g.labels, g.isolation,
                      runner_kinds, runner_browsers, runner_labels, runner_isolation, browser_slots)
      AND pool_admits((SELECT isolation FROM pool), g.kind, g.browser, runner_isolation)
  ),
  windows AS (
    SELECT w.* FROM open_matched m CROSS JOIN LATERAL (
      SELECT j.* FROM jobs j
      WHERE j.location_id = location AND j.org_id = m.org_id AND j.resource = m.resource
        AND job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation) = m.shape
        AND queue_open_at(j.status, j.deadline, j.scheduled_at) <= now()
      ORDER BY j.priority DESC, queue_open_at(j.status, j.deadline, j.scheduled_at), j.id
      LIMIT (SELECT least(depth, greatest(room, depth / greatest(count(*), 1))) FROM open_matched)
    ) w
    UNION ALL
    SELECT w.* FROM live_matched m CROSS JOIN LATERAL (
      SELECT j.* FROM jobs j
      WHERE j.location_id = location AND j.org_id = m.org_id AND j.resource = m.resource
        AND job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation) = m.shape
        AND queue_deadline(j.status, j.deadline) > now()
      ORDER BY j.priority DESC, queue_deadline(j.status, j.deadline), j.id
      LIMIT (SELECT least(depth, greatest(room, depth / greatest(count(*), 1))) FROM live_matched)
    ) w
  ),
  heads AS (
    SELECT h.id, h.org_id, h.resource, h.kind, h.priority, h.scheduled_at, coalesce(h.deadline, h.scheduled_at)
    FROM windows h
    WHERE h.scheduled_at <= now()
      AND ((SELECT all_projects FROM pool) OR location_grants(location, h.project_id))
  ),
  oldest AS (
    SELECT o.id, o.org_id, o.resource, o.kind, o.priority, o.scheduled_at, coalesce(o.deadline, o.scheduled_at)
    FROM aging_matched m CROSS JOIN LATERAL (
      SELECT j.* FROM jobs j
      WHERE j.location_id = location AND j.resource = m.resource
        AND job_shape(j.kind, j.browser, j.browsers, j.labels, j.isolation) = m.shape
        AND queue_aging_at(j.status, j.priority, j.scheduled_at) <= now() - make_interval(secs => aging_seconds)
      ORDER BY queue_aging_at(j.status, j.priority, j.scheduled_at)
      LIMIT (SELECT least(depth, greatest(room, depth / greatest(count(*), 1))) FROM aging_matched)
    ) o
    WHERE (only_org IS NULL OR o.org_id = only_org)
      AND (o.deadline IS NULL OR o.deadline > now())
      AND ((SELECT all_projects FROM pool) OR location_grants(location, o.project_id))
  )
  SELECT * FROM heads
  UNION ALL
  SELECT * FROM oldest o WHERE o.id NOT IN (SELECT h.id FROM heads h)
$$;

CREATE FUNCTION claim_candidates_kept(location uuid, only_org uuid, runner_kinds text[], runner_browsers text[], runner_labels text[], runner_isolation text, browser_slots boolean, browser_room bigint, room bigint, depth bigint, aging_seconds double precision) RETURNS TABLE(id uuid, org_id uuid, resource text, kind text, priority smallint, scheduled_at timestamp with time zone, due_by timestamp with time zone)
    LANGUAGE sql STABLE
    SET enable_seqscan TO 'off'
    AS $$
  SELECT * FROM claim_candidates(location, only_org, runner_kinds, runner_browsers, runner_labels, runner_isolation,
                                 browser_slots, browser_room, room, depth, aging_seconds)
$$;

-- Indexes

CREATE INDEX browser_files_org ON browser_files USING btree (org_id);

CREATE INDEX checks_environment ON checks USING btree (environment_id) WHERE (environment_id IS NOT NULL);

CREATE UNIQUE INDEX checks_in_project ON checks USING btree (project_id, id);

CREATE UNIQUE INDEX checks_key ON checks USING btree (project_id, COALESCE(environment_id, '00000000-0000-0000-0000-000000000000'::uuid), key) WHERE (key IS NOT NULL);

CREATE INDEX checks_org ON checks USING btree (org_id, project_id);

CREATE INDEX checks_paused_with_project ON checks USING btree (project_id) WHERE paused_with_project;

CREATE INDEX checks_reads ON checks USING gin (reads);

CREATE INDEX checks_tags ON checks USING gin (tags);

CREATE INDEX checks_tunnel ON checks USING btree (tunnel_id) WHERE (tunnel_id IS NOT NULL);

CREATE INDEX heartbeat_due ON heartbeat_deadlines USING btree (deadline_at);

CREATE INDEX jobs_active ON jobs USING btree (location_id) WHERE (status = ANY (ARRAY['queued'::text, 'offered'::text, 'leased'::text]));

CREATE INDEX jobs_active_check ON jobs USING btree (check_id, location_id) WHERE (status = ANY (ARRAY['queued'::text, 'offered'::text, 'leased'::text]));

CREATE INDEX jobs_batch ON jobs USING btree (batch_id) WHERE (batch_id IS NOT NULL);

CREATE INDEX jobs_browser_session ON jobs USING btree (browser_session_id) WHERE (browser_session_id IS NOT NULL);

CREATE INDEX jobs_deadline ON jobs USING btree (deadline) WHERE ((status = 'queued'::text) AND (deadline IS NOT NULL));

CREATE INDEX jobs_done ON jobs USING btree (scheduled_at) WHERE (status = ANY (ARRAY['done'::text, 'cancelled'::text]));

CREATE INDEX jobs_finished_at ON jobs USING btree (finished_at) WHERE (finished_at IS NOT NULL);

CREATE INDEX jobs_held ON jobs USING btree (lease_until) WHERE (status = ANY (ARRAY['offered'::text, 'leased'::text]));

CREATE INDEX jobs_project ON jobs USING btree (project_id);

CREATE INDEX jobs_queue_aging ON jobs USING btree (location_id, resource, job_shape(kind, browser, browsers, labels, isolation), queue_aging_at(status, priority, scheduled_at)) WHERE (queue_aging_at(status, priority, scheduled_at) IS NOT NULL);

CREATE INDEX jobs_queue_live ON jobs USING btree (location_id, org_id, resource, job_shape(kind, browser, browsers, labels, isolation), priority DESC, queue_deadline(status, deadline), id) WHERE (queue_deadline(status, deadline) IS NOT NULL);

CREATE INDEX jobs_queue_open ON jobs USING btree (location_id, org_id, resource, job_shape(kind, browser, browsers, labels, isolation), priority DESC, queue_open_at(status, deadline, scheduled_at), id) WHERE (queue_open_at(status, deadline, scheduled_at) IS NOT NULL);

CREATE INDEX jobs_queued ON jobs USING btree (location_id, scheduled_at) WHERE (status = 'queued'::text);

CREATE INDEX jobs_running ON jobs USING btree (location_id, org_id) WHERE (status = ANY (ARRAY['offered'::text, 'leased'::text]));

CREATE INDEX jobs_suite_unit ON jobs USING btree (suite_unit_id) WHERE (suite_unit_id IS NOT NULL);

CREATE UNIQUE INDEX jobs_token ON jobs USING btree (token_hash) WHERE (token_hash IS NOT NULL);

CREATE INDEX jobs_unmetered ON jobs USING btree (finished_at) WHERE ((finished_at IS NOT NULL) AND (metered_at IS NULL));

CREATE INDEX location_keys_location ON location_keys USING btree (location_id, created_at);

CREATE INDEX location_projects_project ON location_projects USING btree (project_id);

CREATE UNIQUE INDEX locations_slug ON locations USING btree (COALESCE(org_id, '00000000-0000-0000-0000-000000000000'::uuid), slug) WHERE (deleted_at IS NULL);

CREATE UNIQUE INDEX runner_connections_open ON runner_connections USING btree (runner_id) WHERE (disconnected_at IS NULL);

CREATE INDEX runner_connections_runner ON runner_connections USING btree (runner_id, connected_at DESC);

CREATE UNIQUE INDEX runners_instance ON runners USING btree (location_id, instance) WHERE ((instance IS NOT NULL) AND (revoked_at IS NULL));

CREATE INDEX runners_key ON runners USING btree (key_id) WHERE (key_id IS NOT NULL);

CREATE INDEX runners_location ON runners USING btree (location_id);

CREATE INDEX runners_registered_seen ON runners USING btree (COALESCE(last_seen_at, created_at)) WHERE (instance IS NOT NULL);

CREATE INDEX schedules_due ON schedules USING btree (next_run_at);

CREATE INDEX secret_store_projects_project ON secret_store_projects USING btree (project_id);

CREATE INDEX secret_stores_tunnel ON secret_stores USING btree (tunnel_id) WHERE (tunnel_id IS NOT NULL);

CREATE INDEX tunnel_agent_sessions_key ON tunnel_agent_sessions USING btree (key_id) WHERE (key_id IS NOT NULL);

CREATE INDEX tunnel_agent_sessions_open ON tunnel_agent_sessions USING btree (tunnel_id) WHERE (disconnected_at IS NULL);

CREATE INDEX tunnel_agents_agent ON tunnel_agents USING btree (tunnel_id, agent_id);

CREATE INDEX tunnel_agents_replica ON tunnel_agents USING btree (replica);

CREATE INDEX tunnel_agents_tunnel ON tunnel_agents USING btree (tunnel_id, seen_at);

CREATE INDEX tunnel_keys_tunnel ON tunnel_keys USING btree (tunnel_id, created_at);

CREATE INDEX tunnel_streams_age ON tunnel_streams USING btree (last_at);

CREATE INDEX tunnel_streams_job ON tunnel_streams USING btree (job_id);

CREATE UNIQUE INDEX tunnel_streams_page ON tunnel_streams USING btree (tunnel_id, id DESC);

CREATE INDEX tunnel_streams_recent ON tunnel_streams USING btree (tunnel_id, last_at DESC);

CREATE UNIQUE INDEX tunnels_name ON tunnels USING btree (project_id, name) WHERE (closed_at IS NULL);

CREATE INDEX tunnels_org ON tunnels USING btree (org_id);

CREATE INDEX variable_versions_expiring ON variable_versions USING btree (superseded_at) WHERE ((ciphertext IS NOT NULL) AND (superseded_at IS NOT NULL));

CREATE UNIQUE INDEX variables_name ON variables USING btree (org_id, COALESCE(project_id, '00000000-0000-0000-0000-000000000000'::uuid), COALESCE(environment_id, '00000000-0000-0000-0000-000000000000'::uuid), name);

CREATE INDEX variables_store ON variables USING btree (store_id) WHERE (store_id IS NOT NULL);

-- Foreign Keys

ALTER TABLE ONLY browser_files
    ADD CONSTRAINT browser_files_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY browser_files
    ADD CONSTRAINT browser_files_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY browser_files
    ADD CONSTRAINT browser_files_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY capture_state
    ADD CONSTRAINT capture_state_check_id_fkey FOREIGN KEY (check_id) REFERENCES checks(id) ON DELETE CASCADE;

ALTER TABLE ONLY capture_state
    ADD CONSTRAINT capture_state_location_id_fkey FOREIGN KEY (location_id) REFERENCES locations(id) ON DELETE CASCADE;

ALTER TABLE ONLY check_locations
    ADD CONSTRAINT check_locations_check_id_fkey FOREIGN KEY (check_id) REFERENCES checks(id) ON DELETE CASCADE;

ALTER TABLE ONLY check_locations
    ADD CONSTRAINT check_locations_location_id_fkey FOREIGN KEY (location_id) REFERENCES locations(id) ON DELETE CASCADE;

ALTER TABLE ONLY check_state
    ADD CONSTRAINT check_state_check_id_fkey FOREIGN KEY (check_id) REFERENCES checks(id) ON DELETE CASCADE;

ALTER TABLE ONLY check_state
    ADD CONSTRAINT check_state_location_id_fkey FOREIGN KEY (location_id) REFERENCES locations(id) ON DELETE CASCADE;

ALTER TABLE ONLY check_versions
    ADD CONSTRAINT check_versions_actor_key_fkey FOREIGN KEY (actor_key) REFERENCES api_keys(id) ON DELETE SET NULL;

ALTER TABLE ONLY check_versions
    ADD CONSTRAINT check_versions_actor_user_fkey FOREIGN KEY (actor_user) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY check_versions
    ADD CONSTRAINT check_versions_check_id_fkey FOREIGN KEY (check_id) REFERENCES checks(id) ON DELETE CASCADE;

ALTER TABLE ONLY checks
    ADD CONSTRAINT checks_muted_by_key_fkey FOREIGN KEY (muted_by_key) REFERENCES api_keys(id) ON DELETE SET NULL;

ALTER TABLE ONLY checks
    ADD CONSTRAINT checks_muted_by_user_fkey FOREIGN KEY (muted_by_user) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY checks
    ADD CONSTRAINT checks_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY checks
    ADD CONSTRAINT checks_project_id_environment_id_fkey FOREIGN KEY (project_id, environment_id) REFERENCES environments(project_id, id);

ALTER TABLE ONLY checks
    ADD CONSTRAINT checks_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY checks
    ADD CONSTRAINT checks_project_id_tunnel_id_fkey FOREIGN KEY (project_id, tunnel_id) REFERENCES tunnels(project_id, id);

ALTER TABLE ONLY environments
    ADD CONSTRAINT environments_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY environments
    ADD CONSTRAINT environments_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY heartbeat_deadlines
    ADD CONSTRAINT heartbeat_deadlines_check_id_fkey FOREIGN KEY (check_id) REFERENCES checks(id) ON DELETE CASCADE;

ALTER TABLE ONLY jobs
    ADD CONSTRAINT jobs_check_fkey FOREIGN KEY (project_id, check_id) REFERENCES checks(project_id, id) ON UPDATE CASCADE ON DELETE CASCADE;

ALTER TABLE ONLY jobs
    ADD CONSTRAINT jobs_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY jobs
    ADD CONSTRAINT jobs_judged_location_id_fkey FOREIGN KEY (judged_location_id) REFERENCES locations(id) ON DELETE CASCADE;

ALTER TABLE ONLY jobs
    ADD CONSTRAINT jobs_location_id_fkey FOREIGN KEY (location_id) REFERENCES locations(id) ON DELETE CASCADE;

ALTER TABLE ONLY jobs
    ADD CONSTRAINT jobs_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY jobs
    ADD CONSTRAINT jobs_project_fkey FOREIGN KEY (org_id, project_id) REFERENCES projects(org_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY jobs
    ADD CONSTRAINT jobs_runner_id_fkey FOREIGN KEY (runner_id) REFERENCES runners(id) ON DELETE SET NULL;

ALTER TABLE ONLY jobs
    ADD CONSTRAINT jobs_tunnel_id_fkey FOREIGN KEY (tunnel_id) REFERENCES tunnels(id) ON DELETE SET NULL;

ALTER TABLE ONLY location_keys
    ADD CONSTRAINT location_keys_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY location_keys
    ADD CONSTRAINT location_keys_location_id_fkey FOREIGN KEY (location_id) REFERENCES locations(id) ON DELETE CASCADE;

ALTER TABLE ONLY location_projects
    ADD CONSTRAINT location_projects_org_id_location_id_fkey FOREIGN KEY (org_id, location_id) REFERENCES locations(org_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY location_projects
    ADD CONSTRAINT location_projects_org_id_project_id_fkey FOREIGN KEY (org_id, project_id) REFERENCES projects(org_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY locations
    ADD CONSTRAINT locations_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY runner_connections
    ADD CONSTRAINT runner_connections_runner_id_fkey FOREIGN KEY (runner_id) REFERENCES runners(id) ON DELETE CASCADE;

ALTER TABLE ONLY runners
    ADD CONSTRAINT runners_key_id_fkey FOREIGN KEY (key_id) REFERENCES location_keys(id) ON DELETE SET NULL;

ALTER TABLE ONLY runners
    ADD CONSTRAINT runners_location_id_fkey FOREIGN KEY (location_id) REFERENCES locations(id) ON DELETE CASCADE;

ALTER TABLE ONLY schedules
    ADD CONSTRAINT schedules_check_id_fkey FOREIGN KEY (check_id) REFERENCES checks(id) ON DELETE CASCADE;

ALTER TABLE ONLY schedules
    ADD CONSTRAINT schedules_location_id_fkey FOREIGN KEY (location_id) REFERENCES locations(id) ON DELETE CASCADE;

ALTER TABLE ONLY secret_store_projects
    ADD CONSTRAINT secret_store_projects_org_id_project_id_fkey FOREIGN KEY (org_id, project_id) REFERENCES projects(org_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY secret_store_projects
    ADD CONSTRAINT secret_store_projects_org_id_store_id_fkey FOREIGN KEY (org_id, store_id) REFERENCES secret_stores(org_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY secret_stores
    ADD CONSTRAINT secret_stores_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY secret_stores
    ADD CONSTRAINT secret_stores_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY secret_stores
    ADD CONSTRAINT secret_stores_tunnel_id_fkey FOREIGN KEY (tunnel_id) REFERENCES tunnels(id);

ALTER TABLE ONLY trust_policy_environments
    ADD CONSTRAINT trust_policy_environments_project_id_environment_id_fkey FOREIGN KEY (project_id, environment_id) REFERENCES environments(project_id, id);

ALTER TABLE ONLY tunnel_agent_sessions
    ADD CONSTRAINT tunnel_agent_sessions_key_id_fkey FOREIGN KEY (key_id) REFERENCES tunnel_keys(id) ON DELETE SET NULL;

ALTER TABLE ONLY tunnel_agent_sessions
    ADD CONSTRAINT tunnel_agent_sessions_tunnel_id_fkey FOREIGN KEY (tunnel_id) REFERENCES tunnels(id) ON DELETE CASCADE;

ALTER TABLE ONLY tunnel_agents
    ADD CONSTRAINT tunnel_agents_key_id_fkey FOREIGN KEY (key_id) REFERENCES tunnel_keys(id) ON DELETE SET NULL;

ALTER TABLE ONLY tunnel_agents
    ADD CONSTRAINT tunnel_agents_tunnel_id_fkey FOREIGN KEY (tunnel_id) REFERENCES tunnels(id) ON DELETE CASCADE;

ALTER TABLE ONLY tunnel_keys
    ADD CONSTRAINT tunnel_keys_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY tunnel_keys
    ADD CONSTRAINT tunnel_keys_tunnel_id_fkey FOREIGN KEY (tunnel_id) REFERENCES tunnels(id) ON DELETE CASCADE;

ALTER TABLE ONLY tunnel_streams
    ADD CONSTRAINT tunnel_streams_check_id_fkey FOREIGN KEY (check_id) REFERENCES checks(id) ON DELETE SET NULL;

ALTER TABLE ONLY tunnel_streams
    ADD CONSTRAINT tunnel_streams_tunnel_id_fkey FOREIGN KEY (tunnel_id) REFERENCES tunnels(id) ON DELETE CASCADE;

ALTER TABLE ONLY tunnels
    ADD CONSTRAINT tunnels_api_key_id_fkey FOREIGN KEY (api_key_id) REFERENCES api_keys(id) ON DELETE SET NULL;

ALTER TABLE ONLY tunnels
    ADD CONSTRAINT tunnels_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY tunnels
    ADD CONSTRAINT tunnels_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY tunnels
    ADD CONSTRAINT tunnels_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY variable_versions
    ADD CONSTRAINT variable_versions_set_by_key_fkey FOREIGN KEY (set_by_key) REFERENCES api_keys(id) ON DELETE SET NULL;

ALTER TABLE ONLY variable_versions
    ADD CONSTRAINT variable_versions_set_by_user_fkey FOREIGN KEY (set_by_user) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY variable_versions
    ADD CONSTRAINT variable_versions_store_id_fkey FOREIGN KEY (store_id) REFERENCES secret_stores(id) ON DELETE SET NULL;

ALTER TABLE ONLY variable_versions
    ADD CONSTRAINT variable_versions_variable_id_fkey FOREIGN KEY (variable_id) REFERENCES variables(id) ON DELETE CASCADE;

ALTER TABLE ONLY variables
    ADD CONSTRAINT variables_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY variables
    ADD CONSTRAINT variables_project_id_environment_id_fkey FOREIGN KEY (project_id, environment_id) REFERENCES environments(project_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY variables
    ADD CONSTRAINT variables_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY variables
    ADD CONSTRAINT variables_store_fkey FOREIGN KEY (org_id, store_id) REFERENCES secret_stores(org_id, id);

-- Seed Data

INSERT INTO locations (id, org_id, slug, name, region, isolation)
VALUES ('00000000-0000-0000-0000-000000000001', NULL, 'control-plane', 'Control plane', '', 'process')
ON CONFLICT (id) DO NOTHING;

-- Triggers

CREATE TRIGGER jobs_finished BEFORE UPDATE OF status ON jobs FOR EACH ROW WHEN (((new.status = ANY (ARRAY['done'::text, 'cancelled'::text])) AND (old.status <> ALL (ARRAY['done'::text, 'cancelled'::text])))) EXECUTE FUNCTION job_finished();

CREATE TRIGGER jobs_withdrawn_delete AFTER DELETE ON jobs FOR EACH ROW WHEN ((old.status = ANY (ARRAY['offered'::text, 'leased'::text]))) EXECUTE FUNCTION job_withdrawn();

CREATE TRIGGER jobs_withdrawn_update AFTER UPDATE OF status ON jobs FOR EACH ROW WHEN (((old.status = ANY (ARRAY['offered'::text, 'leased'::text])) AND (new.status = ANY (ARRAY['queued'::text, 'cancelled'::text])))) EXECUTE FUNCTION job_withdrawn();

CREATE TRIGGER locations_isolation BEFORE INSERT ON locations FOR EACH ROW EXECUTE FUNCTION location_isolation();
