-- v0.1.0 baseline (4/6): test suites, artifacts, visual regression, browser sessions, and built-in agent runs.

-- Tables

CREATE TABLE agent_actions (
    id uuid DEFAULT uuidv7() NOT NULL,
    run_id uuid NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    tool text NOT NULL,
    input jsonb NOT NULL,
    summary text NOT NULL,
    diff jsonb,
    status text DEFAULT 'pending'::text NOT NULL,
    autonomous boolean DEFAULT false NOT NULL,
    result jsonb,
    error text,
    decided_by uuid,
    decided_at timestamp with time zone,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT agent_actions_status_check CHECK ((status = ANY (ARRAY['pending'::text, 'rejected'::text, 'done'::text, 'failed'::text])))
);

CREATE TABLE agent_runs (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    kind text NOT NULL,
    status text DEFAULT 'queued'::text NOT NULL,
    stop_reason text,
    summary text,
    goal text,
    url text,
    location_id uuid,
    browser text DEFAULT 'chromium'::text NOT NULL,
    credentials text[] DEFAULT '{}'::text[] NOT NULL,
    incident_id uuid,
    check_id uuid,
    session_id uuid,
    autonomy text DEFAULT 'suggest'::text NOT NULL,
    model text NOT NULL,
    max_turns integer NOT NULL,
    max_seconds integer NOT NULL,
    max_micros bigint NOT NULL,
    turns integer DEFAULT 0 NOT NULL,
    spent_micros bigint DEFAULT 0 NOT NULL,
    waited_ms bigint DEFAULT 0 NOT NULL,
    system text,
    tools jsonb,
    messages jsonb DEFAULT '[]'::jsonb NOT NULL,
    pending jsonb DEFAULT '[]'::jsonb NOT NULL,
    notes jsonb DEFAULT '[]'::jsonb NOT NULL,
    result jsonb,
    cancel_requested_at timestamp with time zone,
    paused_at timestamp with time zone,
    lease_until timestamp with time zone,
    lease_holder uuid,
    next_step_at timestamp with time zone DEFAULT now() NOT NULL,
    created_by uuid,
    created_via text DEFAULT 'web'::text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    started_at timestamp with time zone,
    finished_at timestamp with time zone,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    tunnel_id uuid,
    session_options jsonb DEFAULT '{}'::jsonb NOT NULL,
    output_schema jsonb,
    CONSTRAINT agent_runs_autonomy_check CHECK ((autonomy = ANY (ARRAY['suggest'::text, 'checks'::text, 'full'::text]))),
    CONSTRAINT agent_runs_created_via_check CHECK ((created_via = ANY (ARRAY['web'::text, 'api'::text, 'mcp'::text, 'cli'::text, 'system'::text]))),
    CONSTRAINT agent_runs_max_micros_check CHECK ((max_micros > 0)),
    CONSTRAINT agent_runs_max_seconds_check CHECK ((max_seconds > 0)),
    CONSTRAINT agent_runs_max_turns_check CHECK ((max_turns > 0)),
    CONSTRAINT agent_runs_status_check CHECK ((status = ANY (ARRAY['queued'::text, 'running'::text, 'paused'::text, 'succeeded'::text, 'failed'::text, 'stopped'::text, 'cancelled'::text])))
);

CREATE TABLE blob_projects (
    org_id uuid NOT NULL,
    digest text NOT NULL,
    project_id uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE blobs (
    org_id uuid NOT NULL,
    digest text NOT NULL,
    size bigint NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    used_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT blobs_digest_check CHECK ((digest ~ '^[0-9a-f]{64}$'::text)),
    CONSTRAINT blobs_size_check CHECK ((size >= 0))
);

CREATE TABLE browser_profiles (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    name text NOT NULL,
    ciphertext bytea,
    size integer DEFAULT 0 NOT NULL,
    summary jsonb DEFAULT '{}'::jsonb NOT NULL,
    writer_session_id uuid,
    last_session_id uuid,
    created_by uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    saved_at timestamp with time zone,
    last_used_at timestamp with time zone,
    CONSTRAINT browser_profiles_size_check CHECK ((size >= 0))
);

CREATE TABLE browser_session_events (
    id uuid DEFAULT uuidv7() NOT NULL,
    session_id uuid NOT NULL,
    at timestamp with time zone DEFAULT now() NOT NULL,
    kind text NOT NULL,
    actor_id uuid,
    actor_name text,
    data jsonb DEFAULT '{}'::jsonb NOT NULL
);

CREATE TABLE browser_session_secrets (
    session_id uuid NOT NULL,
    name text NOT NULL,
    ciphertext bytea NOT NULL,
    field text,
    host text,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE browser_session_tokens (
    id uuid DEFAULT uuidv7() NOT NULL,
    session_id uuid NOT NULL,
    endpoint text NOT NULL,
    token_hash bytea NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    created_by uuid,
    api_key_id uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    agent_grant_id uuid,
    CONSTRAINT browser_session_tokens_endpoint_check CHECK ((endpoint = ANY (ARRAY['cdp'::text, 'mcp'::text])))
);

CREATE TABLE browser_sessions (
    id uuid DEFAULT uuidv7() CONSTRAINT recordings_id_not_null NOT NULL,
    org_id uuid CONSTRAINT recordings_org_id_not_null NOT NULL,
    project_id uuid CONSTRAINT recordings_project_id_not_null NOT NULL,
    location_id uuid CONSTRAINT recordings_location_id_not_null NOT NULL,
    url text,
    device text,
    viewport jsonb,
    status text DEFAULT 'queued'::text CONSTRAINT recordings_status_not_null NOT NULL,
    ended_reason text,
    error text,
    spec text,
    actions jsonb DEFAULT '[]'::jsonb CONSTRAINT recordings_actions_not_null NOT NULL,
    max_seconds integer CONSTRAINT recordings_max_seconds_not_null NOT NULL,
    idle_seconds integer CONSTRAINT recordings_idle_seconds_not_null NOT NULL,
    stop_requested_at timestamp with time zone,
    relay_replica uuid,
    relay_url text,
    created_by uuid,
    created_at timestamp with time zone DEFAULT now() CONSTRAINT recordings_created_at_not_null NOT NULL,
    started_at timestamp with time zone,
    ended_at timestamp with time zone,
    kind text DEFAULT 'ferridriver'::text NOT NULL,
    recorder boolean DEFAULT false NOT NULL,
    name text,
    api_key_id uuid,
    agent_grant_id uuid,
    started_via text DEFAULT 'session'::text NOT NULL,
    client text,
    touched_at timestamp with time zone,
    tunnel_id uuid,
    script_style text DEFAULT 'test'::text NOT NULL,
    labels jsonb DEFAULT '{}'::jsonb NOT NULL,
    record boolean DEFAULT true NOT NULL,
    browser_file_id uuid,
    browser_file_name text,
    driver_id uuid,
    driver_since timestamp with time zone,
    clients jsonb DEFAULT '{}'::jsonb NOT NULL,
    idle_at timestamp with time zone,
    human_request jsonb,
    stopped_by text,
    state_request jsonb,
    evidence jsonb,
    profile_id uuid,
    profile_name text,
    profile_write boolean DEFAULT false NOT NULL,
    proxy jsonb,
    browser text DEFAULT 'chromium'::text NOT NULL,
    agent_run_id uuid,
    color_scheme text,
    locale text,
    timezone text,
    geolocation jsonb,
    extra_headers jsonb DEFAULT '[]'::jsonb NOT NULL,
    display text DEFAULT 'auto'::text NOT NULL,
    active_display text,
    navigation_policy jsonb,
    enable_webmcp boolean DEFAULT false NOT NULL,
    CONSTRAINT browser_sessions_active_display_check CHECK (((active_display IS NULL) OR (active_display = ANY (ARRAY['wayland'::text, 'screencast'::text])))),
    CONSTRAINT browser_sessions_browser_check CHECK ((browser = ANY (ARRAY['chromium'::text, 'firefox'::text, 'webkit'::text, 'lightpanda'::text]))),
    CONSTRAINT browser_sessions_display_check CHECK ((display = ANY (ARRAY['auto'::text, 'wayland'::text, 'screencast'::text]))),
    CONSTRAINT browser_sessions_kind_check CHECK ((kind = ANY (ARRAY['ferridriver'::text, 'cdp'::text, 'mcp'::text]))),
    CONSTRAINT browser_sessions_labels_check CHECK ((jsonb_typeof(labels) = 'object'::text)),
    CONSTRAINT browser_sessions_recorder_kind CHECK (((NOT recorder) OR (kind = 'ferridriver'::text))),
    CONSTRAINT browser_sessions_script_style_check CHECK ((script_style = ANY (ARRAY['test'::text, 'script'::text, 'bdd'::text]))),
    CONSTRAINT browser_sessions_status_check CHECK ((status = ANY (ARRAY['queued'::text, 'starting'::text, 'active'::text, 'finished'::text, 'failed'::text, 'cancelled'::text]))),
    CONSTRAINT recordings_ended_reason_check CHECK ((ended_reason = ANY (ARRAY['stopped'::text, 'time_limit'::text, 'idle'::text, 'error'::text, 'cancelled'::text, 'runner_lost'::text, 'no_runner'::text])))
);

CREATE TABLE manifest_projects (
    org_id uuid NOT NULL,
    digest text NOT NULL,
    project_id uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE manifests (
    org_id uuid NOT NULL,
    digest text NOT NULL,
    files integer NOT NULL,
    size bigint NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    used_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT manifests_digest_check CHECK ((digest ~ '^[0-9a-f]{64}$'::text))
);

CREATE TABLE suite_channels (
    suite_id uuid NOT NULL,
    channel_id uuid NOT NULL
);

CREATE TABLE suite_runs (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    environment_id uuid,
    location_id uuid NOT NULL,
    mode text NOT NULL,
    manifest text NOT NULL,
    listing text NOT NULL,
    workdir text DEFAULT ''::text NOT NULL,
    config text,
    ci_provider text,
    repository text,
    branch text,
    commit_sha text,
    build_id text,
    build_attempt integer DEFAULT 1 NOT NULL,
    build_url text,
    labels text[] DEFAULT '{}'::text[] NOT NULL,
    browser text DEFAULT 'chromium'::text NOT NULL,
    max_failures integer,
    retries integer,
    workers smallint DEFAULT 1 NOT NULL,
    env_names text[] DEFAULT '{}'::text[] NOT NULL,
    status text DEFAULT 'running'::text NOT NULL,
    reason text,
    total integer NOT NULL,
    passed integer DEFAULT 0 NOT NULL,
    failed integer DEFAULT 0 NOT NULL,
    flaky integer DEFAULT 0 NOT NULL,
    skipped integer DEFAULT 0 NOT NULL,
    results_seq bigint DEFAULT 0 NOT NULL,
    created_by uuid,
    api_key_id uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    started_at timestamp with time zone,
    finished_at timestamp with time zone,
    trust_policy_id uuid,
    oidc_claims jsonb,
    tunnel_id uuid,
    skip_web_server boolean DEFAULT false NOT NULL,
    suite_id uuid NOT NULL,
    message text,
    pull_request integer,
    trigger text DEFAULT 'local'::text NOT NULL,
    fingerprint text DEFAULT ''::text NOT NULL,
    rerun_of uuid,
    only_failed boolean DEFAULT false NOT NULL,
    stopped_by text,
    stopped_by_name text,
    prioritized integer DEFAULT 0 NOT NULL,
    prioritized_from uuid,
    muted uuid[] DEFAULT '{}'::uuid[] NOT NULL,
    muted_failed integer DEFAULT 0 NOT NULL,
    failed_tests uuid[] DEFAULT '{}'::uuid[] NOT NULL,
    CONSTRAINT suite_runs_browser_check CHECK ((browser = ANY (ARRAY['chromium'::text, 'firefox'::text, 'webkit'::text, 'lightpanda'::text]))),
    CONSTRAINT suite_runs_max_failures_check CHECK ((max_failures > 0)),
    CONSTRAINT suite_runs_mode_check CHECK ((mode = ANY (ARRAY['test'::text, 'bdd'::text]))),
    CONSTRAINT suite_runs_retries_check CHECK (((retries >= 0) AND (retries <= 10))),
    CONSTRAINT suite_runs_status_check CHECK ((status = ANY (ARRAY['running'::text, 'passed'::text, 'failed'::text, 'not_judged'::text, 'cancelled'::text]))),
    CONSTRAINT suite_runs_stopped_by_check CHECK ((stopped_by = ANY (ARRAY['person'::text, 'api_key'::text, 'ci'::text, 'max_failures'::text]))),
    CONSTRAINT suite_runs_trigger_check CHECK ((trigger = ANY (ARRAY['push'::text, 'pull_request'::text, 'schedule'::text, 'manual'::text, 'local'::text]))),
    CONSTRAINT suite_runs_workers_check CHECK (((workers >= 1) AND (workers <= 32)))
);

CREATE TABLE suite_test_triage (
    suite_run_id uuid NOT NULL,
    test_id uuid NOT NULL,
    org_id uuid NOT NULL,
    category text,
    issue_url text,
    note text,
    updated_by uuid,
    api_key_id uuid,
    updated_by_name text,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT suite_test_triage_category_check CHECK (((category IS NULL) OR (category = ANY (ARRAY['product_bug'::text, 'automation_bug'::text, 'environment'::text, 'flaky'::text, 'to_investigate'::text])))),
    CONSTRAINT suite_test_triage_check CHECK (((category IS NOT NULL) OR (issue_url IS NOT NULL) OR (note IS NOT NULL))),
    CONSTRAINT suite_test_triage_issue_url_check CHECK (((issue_url IS NULL) OR ((length(issue_url) <= 2000) AND (issue_url ~ '^https?://'::text)))),
    CONSTRAINT suite_test_triage_note_check CHECK (((note IS NULL) OR (length(note) <= 1000)))
);

CREATE TABLE suite_unit_events (
    suite_unit_id uuid NOT NULL,
    seq bigint NOT NULL,
    line text NOT NULL
);

CREATE TABLE suite_units (
    id uuid DEFAULT uuidv7() NOT NULL,
    suite_run_id uuid NOT NULL,
    ordinal integer NOT NULL,
    tests uuid[] NOT NULL,
    expected_ms integer NOT NULL,
    timeout_ms integer NOT NULL,
    delivery smallint DEFAULT 1 NOT NULL,
    replaces uuid,
    status text DEFAULT 'queued'::text NOT NULL,
    cause text,
    error text,
    exit_code integer,
    runner_id uuid,
    runner_name text,
    events_seq bigint DEFAULT 0 NOT NULL,
    started_at timestamp with time zone,
    finished_at timestamp with time zone,
    CONSTRAINT suite_units_cause_check CHECK ((cause = ANY (ARRAY['check'::text, 'platform'::text]))),
    CONSTRAINT suite_units_status_check CHECK ((status = ANY (ARRAY['queued'::text, 'running'::text, 'passed'::text, 'failed'::text, 'lost'::text, 'error'::text, 'cancelled'::text])))
);

CREATE TABLE suites (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    source text NOT NULL,
    name text NOT NULL,
    default_branch text,
    notify_every_branch boolean DEFAULT false NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    last_run_at timestamp with time zone,
    CONSTRAINT suites_default_branch_check CHECK (((length(default_branch) >= 1) AND (length(default_branch) <= 255))),
    CONSTRAINT suites_name_check CHECK (((length(name) >= 1) AND (length(name) <= 100)))
);

CREATE TABLE test_mutes (
    test_id uuid NOT NULL,
    org_id uuid NOT NULL,
    reason text NOT NULL,
    until timestamp with time zone NOT NULL,
    muted_by uuid,
    api_key_id uuid,
    by_name text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT test_mutes_reason_check CHECK (((length(reason) >= 1) AND (length(reason) <= 500)))
);

CREATE TABLE test_results (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    test_id uuid NOT NULL,
    suite_run_id uuid,
    suite_unit_id uuid,
    seq bigint NOT NULL,
    delivery smallint DEFAULT 1 NOT NULL,
    attempt smallint NOT NULL,
    final boolean NOT NULL,
    status text NOT NULL,
    duration_ms integer NOT NULL,
    started_at timestamp with time zone,
    error text,
    error_stack text,
    steps jsonb DEFAULT '[]'::jsonb NOT NULL,
    artifacts jsonb DEFAULT '[]'::jsonb NOT NULL,
    worker_index integer,
    runner_id uuid,
    runner_name text,
    location_id uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    run_id uuid,
    first_run_id uuid,
    error_fingerprint text,
    CONSTRAINT test_results_one_run CHECK (((suite_run_id IS NULL) OR (run_id IS NULL))),
    CONSTRAINT test_results_status_check CHECK ((status = ANY (ARRAY['passed'::text, 'failed'::text, 'timed_out'::text, 'skipped'::text, 'interrupted'::text])))
);

CREATE TABLE tests (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    source text NOT NULL,
    stable_id text NOT NULL,
    title_path text[] NOT NULL,
    file text NOT NULL,
    line integer,
    config_project text DEFAULT ''::text NOT NULL,
    repeat_index integer DEFAULT 0 NOT NULL,
    tags text[] DEFAULT '{}'::text[] NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    seen_at timestamp with time zone DEFAULT now() NOT NULL,
    check_id uuid
);

CREATE TABLE visual_baselines (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    test_id uuid NOT NULL,
    name text NOT NULL,
    browser text NOT NULL,
    platform text NOT NULL,
    branch text NOT NULL,
    path text NOT NULL,
    digest text NOT NULL,
    width integer,
    height integer,
    comparison_id uuid,
    approved_by uuid,
    approved_by_name text,
    approved_via text NOT NULL,
    approved_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT visual_baselines_browser_check CHECK ((browser = ANY (ARRAY['chromium'::text, 'firefox'::text, 'webkit'::text, 'lightpanda'::text]))),
    CONSTRAINT visual_baselines_digest_check CHECK ((digest ~ '^[0-9a-f]{64}$'::text))
);

CREATE TABLE visual_comparisons (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    test_id uuid NOT NULL,
    test_result_id uuid NOT NULL,
    suite_run_id uuid,
    check_id uuid,
    run_id uuid,
    name text NOT NULL,
    browser text NOT NULL,
    platform text NOT NULL,
    branch text NOT NULL,
    managed boolean NOT NULL,
    path text,
    status text NOT NULL,
    failed boolean DEFAULT false NOT NULL,
    message text,
    diff_pixels bigint,
    diff_ratio double precision,
    width integer,
    height integer,
    threshold double precision,
    max_diff_pixels bigint,
    max_diff_pixel_ratio double precision,
    actual_digest text,
    expected_digest text,
    diff_digest text,
    baseline_id uuid,
    baseline_branch text,
    review text,
    review_via text,
    reviewed_by uuid,
    reviewed_by_name text,
    reviewed_at timestamp with time zone,
    review_comment text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT visual_comparisons_review_check CHECK ((review = ANY (ARRAY['unreviewed'::text, 'approved'::text, 'rejected'::text]))),
    CONSTRAINT visual_comparisons_status_check CHECK ((status = ANY (ARRAY['passed'::text, 'changed'::text, 'new'::text, 'missing'::text])))
);

CREATE TABLE visual_masks (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    test_id uuid NOT NULL,
    name text NOT NULL,
    browser text NOT NULL,
    regions jsonb DEFAULT '[]'::jsonb NOT NULL,
    updated_by uuid,
    updated_at timestamp with time zone DEFAULT now() NOT NULL
);

-- Constraints

ALTER TABLE ONLY agent_actions
    ADD CONSTRAINT agent_actions_pkey PRIMARY KEY (id);

ALTER TABLE agent_runs
    ADD CONSTRAINT agent_runs_kind_check CHECK ((kind = ANY (ARRAY['author'::text, 'incident'::text, 'task'::text])));

ALTER TABLE ONLY agent_runs
    ADD CONSTRAINT agent_runs_pkey PRIMARY KEY (id);

ALTER TABLE ONLY blob_projects
    ADD CONSTRAINT blob_projects_pkey PRIMARY KEY (org_id, digest, project_id);

ALTER TABLE ONLY blobs
    ADD CONSTRAINT blobs_pkey PRIMARY KEY (org_id, digest);

ALTER TABLE ONLY browser_profiles
    ADD CONSTRAINT browser_profiles_pkey PRIMARY KEY (id);

ALTER TABLE ONLY browser_profiles
    ADD CONSTRAINT browser_profiles_project_id_name_key UNIQUE (project_id, name);

ALTER TABLE ONLY browser_session_events
    ADD CONSTRAINT browser_session_events_pkey PRIMARY KEY (id);

ALTER TABLE ONLY browser_session_secrets
    ADD CONSTRAINT browser_session_secrets_pkey PRIMARY KEY (session_id, name);

ALTER TABLE ONLY browser_session_tokens
    ADD CONSTRAINT browser_session_tokens_pkey PRIMARY KEY (id);

ALTER TABLE ONLY browser_session_tokens
    ADD CONSTRAINT browser_session_tokens_token_hash_key UNIQUE (token_hash);

ALTER TABLE ONLY browser_sessions
    ADD CONSTRAINT browser_sessions_pkey PRIMARY KEY (id);

ALTER TABLE ONLY manifest_projects
    ADD CONSTRAINT manifest_projects_pkey PRIMARY KEY (org_id, digest, project_id);

ALTER TABLE ONLY manifests
    ADD CONSTRAINT manifests_pkey PRIMARY KEY (org_id, digest);

ALTER TABLE ONLY suite_channels
    ADD CONSTRAINT suite_channels_pkey PRIMARY KEY (suite_id, channel_id);

ALTER TABLE ONLY suite_runs
    ADD CONSTRAINT suite_runs_pkey PRIMARY KEY (id);

ALTER TABLE ONLY suite_test_triage
    ADD CONSTRAINT suite_test_triage_pkey PRIMARY KEY (suite_run_id, test_id);

ALTER TABLE ONLY suite_unit_events
    ADD CONSTRAINT suite_unit_events_pkey PRIMARY KEY (suite_unit_id, seq);

ALTER TABLE ONLY suite_units
    ADD CONSTRAINT suite_units_pkey PRIMARY KEY (id);

ALTER TABLE ONLY suite_units
    ADD CONSTRAINT suite_units_suite_run_id_ordinal_key UNIQUE (suite_run_id, ordinal);

ALTER TABLE ONLY suites
    ADD CONSTRAINT suites_pkey PRIMARY KEY (id);

ALTER TABLE ONLY suites
    ADD CONSTRAINT suites_project_id_source_key UNIQUE (project_id, source);

ALTER TABLE ONLY test_mutes
    ADD CONSTRAINT test_mutes_pkey PRIMARY KEY (test_id);

ALTER TABLE ONLY test_results
    ADD CONSTRAINT test_results_pkey PRIMARY KEY (id);

ALTER TABLE ONLY test_results
    ADD CONSTRAINT test_results_suite_unit_id_test_id_attempt_key UNIQUE (suite_unit_id, test_id, attempt);

ALTER TABLE ONLY tests
    ADD CONSTRAINT tests_pkey PRIMARY KEY (id);

ALTER TABLE ONLY tests
    ADD CONSTRAINT tests_project_id_source_stable_id_key UNIQUE (project_id, source, stable_id);

ALTER TABLE ONLY visual_baselines
    ADD CONSTRAINT visual_baselines_pkey PRIMARY KEY (id);

ALTER TABLE ONLY visual_baselines
    ADD CONSTRAINT visual_baselines_test_id_name_browser_platform_branch_key UNIQUE (test_id, name, browser, platform, branch);

ALTER TABLE ONLY visual_comparisons
    ADD CONSTRAINT visual_comparisons_pkey PRIMARY KEY (id);

ALTER TABLE ONLY visual_comparisons
    ADD CONSTRAINT visual_comparisons_test_result_id_name_key UNIQUE (test_result_id, name);

ALTER TABLE ONLY visual_masks
    ADD CONSTRAINT visual_masks_pkey PRIMARY KEY (id);

ALTER TABLE ONLY visual_masks
    ADD CONSTRAINT visual_masks_project_id_test_id_name_browser_key UNIQUE (project_id, test_id, name, browser);

-- Functions

CREATE FUNCTION job_requirements() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  IF NEW.resource IS NULL THEN
    NEW.browser := job_browser(NEW.kind, NEW.payload,
                               (SELECT c.kind FROM checks c WHERE c.id = NEW.check_id),
                               (SELECT c.config FROM checks c WHERE c.id = NEW.check_id));
    NEW.browsers := job_browsers(NEW.kind, NEW.payload,
                                 (SELECT c.kind FROM checks c WHERE c.id = NEW.check_id),
                                 (SELECT c.config FROM checks c WHERE c.id = NEW.check_id));
    NEW.resource := CASE WHEN NEW.browser IS NULL THEN 'cpu' ELSE 'browser' END;
  END IF;
  IF NEW.priority IS NULL THEN
    NEW.priority := job_priority(NEW.kind, NEW.trigger);
  END IF;
  IF NEW.check_id IS NOT NULL AND NEW.labels = '{}' THEN
    NEW.labels := coalesce((SELECT c.runner_labels FROM checks c WHERE c.id = NEW.check_id), '{}');
  END IF;
  IF job_runs_customer_code(NEW.kind, NEW.browser)
     AND (SELECT l.isolation FROM locations l WHERE l.id = NEW.location_id) = 'sandbox' THEN
    NEW.isolation := 'sandbox';
  END IF;
  RETURN NEW;
END $$;

CREATE FUNCTION job_tunnel(j jobs) RETURNS uuid
    LANGUAGE sql STABLE
    AS $$
  SELECT CASE j.kind
    WHEN 'run' THEN (SELECT c.tunnel_id FROM checks c WHERE c.id = j.check_id)
    WHEN 'trial' THEN (SELECT t.id FROM tunnels t
                       WHERE t.id = (j.payload->>'tunnelId')::uuid AND t.org_id = j.org_id AND t.closed_at IS NULL)
    WHEN 'session' THEN (SELECT s.tunnel_id FROM browser_sessions s WHERE s.id = j.browser_session_id)
    WHEN 'suite' THEN (SELECT r.tunnel_id FROM suite_units u JOIN suite_runs r ON r.id = u.suite_run_id
                       WHERE u.id = j.suite_unit_id)
  END
$$;

-- Indexes

CREATE INDEX agent_actions_pending ON agent_actions USING btree (project_id, id) WHERE (status = 'pending'::text);

CREATE INDEX agent_actions_run ON agent_actions USING btree (run_id, id);

CREATE INDEX agent_runs_due ON agent_runs USING btree (next_step_at) WHERE (status = ANY (ARRAY['queued'::text, 'running'::text]));

CREATE INDEX agent_runs_incident ON agent_runs USING btree (incident_id, id DESC) WHERE (incident_id IS NOT NULL);

CREATE UNIQUE INDEX agent_runs_incident_once ON agent_runs USING btree (incident_id) WHERE (created_via = 'system'::text);

CREATE INDEX agent_runs_org ON agent_runs USING btree (org_id, id DESC);

CREATE INDEX agent_runs_project ON agent_runs USING btree (project_id, id DESC);

CREATE INDEX blob_projects_project ON blob_projects USING btree (project_id);

CREATE INDEX blobs_used ON blobs USING btree (used_at);

CREATE INDEX browser_profiles_org ON browser_profiles USING btree (org_id);

CREATE INDEX browser_profiles_writer ON browser_profiles USING btree (writer_session_id) WHERE (writer_session_id IS NOT NULL);

CREATE INDEX browser_session_events_session ON browser_session_events USING btree (session_id, id);

CREATE INDEX browser_session_tokens_expires ON browser_session_tokens USING btree (expires_at);

CREATE INDEX browser_session_tokens_session ON browser_session_tokens USING btree (session_id);

CREATE INDEX browser_sessions_ended ON browser_sessions USING btree (ended_at) WHERE (ended_at IS NOT NULL);

CREATE INDEX browser_sessions_labels ON browser_sessions USING gin (labels jsonb_path_ops);

CREATE INDEX browser_sessions_open ON browser_sessions USING btree (org_id) WHERE (status = ANY (ARRAY['queued'::text, 'starting'::text, 'active'::text]));

CREATE INDEX browser_sessions_org ON browser_sessions USING btree (org_id, id DESC);

CREATE INDEX browser_sessions_project ON browser_sessions USING btree (project_id, id DESC);

CREATE INDEX manifest_projects_project ON manifest_projects USING btree (project_id);

CREATE INDEX manifests_used ON manifests USING btree (used_at);

CREATE INDEX suite_channels_channel ON suite_channels USING btree (channel_id);

CREATE UNIQUE INDEX suite_runs_build ON suite_runs USING btree (project_id, build_id, build_attempt, fingerprint) WHERE (build_id IS NOT NULL);

CREATE INDEX suite_runs_org ON suite_runs USING btree (org_id, id DESC);

CREATE INDEX suite_runs_project ON suite_runs USING btree (project_id, id DESC);

CREATE INDEX suite_runs_suite ON suite_runs USING btree (suite_id, id DESC);

CREATE INDEX suite_runs_suite_branch ON suite_runs USING btree (suite_id, branch, id DESC);

CREATE INDEX suite_test_triage_org_test ON suite_test_triage USING btree (org_id, test_id, updated_at DESC);

CREATE INDEX suites_org ON suites USING btree (org_id, project_id);

CREATE INDEX test_results_chain ON test_results USING btree (first_run_id) WHERE (first_run_id IS NOT NULL);

CREATE INDEX test_results_fingerprint ON test_results USING btree (org_id, error_fingerprint) WHERE (error_fingerprint IS NOT NULL);

CREATE UNIQUE INDEX test_results_monitor ON test_results USING btree (run_id, test_id) WHERE (run_id IS NOT NULL);

CREATE INDEX test_results_run ON test_results USING btree (suite_run_id, seq);

CREATE INDEX test_results_test ON test_results USING btree (test_id, id DESC);

CREATE INDEX tests_check ON tests USING btree (check_id) WHERE (check_id IS NOT NULL);

CREATE INDEX visual_baselines_digest ON visual_baselines USING btree (org_id, digest);

CREATE INDEX visual_baselines_project ON visual_baselines USING btree (project_id, branch);

CREATE INDEX visual_comparisons_actual ON visual_comparisons USING btree (org_id, actual_digest) WHERE (actual_digest IS NOT NULL);

CREATE INDEX visual_comparisons_check ON visual_comparisons USING btree (check_id, id DESC) WHERE (check_id IS NOT NULL);

CREATE INDEX visual_comparisons_diff ON visual_comparisons USING btree (org_id, diff_digest) WHERE (diff_digest IS NOT NULL);

CREATE INDEX visual_comparisons_expected ON visual_comparisons USING btree (org_id, expected_digest) WHERE ((expected_digest IS NOT NULL) AND (status <> 'passed'::text));

CREATE INDEX visual_comparisons_key ON visual_comparisons USING btree (test_id, name, browser, platform, branch, id DESC) WHERE (status <> 'passed'::text);

CREATE INDEX visual_comparisons_run ON visual_comparisons USING btree (run_id) WHERE (run_id IS NOT NULL);

CREATE INDEX visual_comparisons_suite_run ON visual_comparisons USING btree (suite_run_id) WHERE (suite_run_id IS NOT NULL);

CREATE INDEX visual_comparisons_unreviewed ON visual_comparisons USING btree (project_id, id DESC) WHERE (review = 'unreviewed'::text);

CREATE INDEX visual_masks_project_test_idx ON visual_masks USING btree (project_id, test_id);

-- Foreign Keys

ALTER TABLE ONLY agent_actions
    ADD CONSTRAINT agent_actions_decided_by_fkey FOREIGN KEY (decided_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY agent_actions
    ADD CONSTRAINT agent_actions_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY agent_actions
    ADD CONSTRAINT agent_actions_org_id_project_id_fkey FOREIGN KEY (org_id, project_id) REFERENCES projects(org_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY agent_actions
    ADD CONSTRAINT agent_actions_run_id_fkey FOREIGN KEY (run_id) REFERENCES agent_runs(id) ON DELETE CASCADE;

ALTER TABLE ONLY agent_runs
    ADD CONSTRAINT agent_runs_check_id_fkey FOREIGN KEY (check_id) REFERENCES checks(id) ON DELETE SET NULL;

ALTER TABLE ONLY agent_runs
    ADD CONSTRAINT agent_runs_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY agent_runs
    ADD CONSTRAINT agent_runs_location_id_fkey FOREIGN KEY (location_id) REFERENCES locations(id) ON DELETE SET NULL;

ALTER TABLE ONLY agent_runs
    ADD CONSTRAINT agent_runs_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY agent_runs
    ADD CONSTRAINT agent_runs_org_id_project_id_fkey FOREIGN KEY (org_id, project_id) REFERENCES projects(org_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY agent_runs
    ADD CONSTRAINT agent_runs_session_id_fkey FOREIGN KEY (session_id) REFERENCES browser_sessions(id) ON DELETE SET NULL;

ALTER TABLE ONLY agent_runs
    ADD CONSTRAINT agent_runs_tunnel_id_fkey FOREIGN KEY (tunnel_id) REFERENCES tunnels(id) ON DELETE SET NULL;

ALTER TABLE ONLY api_keys
    ADD CONSTRAINT api_keys_agent_run_id_fkey FOREIGN KEY (agent_run_id) REFERENCES agent_runs(id) ON DELETE CASCADE;

ALTER TABLE ONLY blob_projects
    ADD CONSTRAINT blob_projects_org_id_digest_fkey FOREIGN KEY (org_id, digest) REFERENCES blobs(org_id, digest) ON DELETE CASCADE;

ALTER TABLE ONLY blob_projects
    ADD CONSTRAINT blob_projects_org_id_project_id_fkey FOREIGN KEY (org_id, project_id) REFERENCES projects(org_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY blobs
    ADD CONSTRAINT blobs_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY browser_profiles
    ADD CONSTRAINT browser_profiles_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY browser_profiles
    ADD CONSTRAINT browser_profiles_last_session_id_fkey FOREIGN KEY (last_session_id) REFERENCES browser_sessions(id) ON DELETE SET NULL;

ALTER TABLE ONLY browser_profiles
    ADD CONSTRAINT browser_profiles_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY browser_profiles
    ADD CONSTRAINT browser_profiles_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY browser_profiles
    ADD CONSTRAINT browser_profiles_writer_session_id_fkey FOREIGN KEY (writer_session_id) REFERENCES browser_sessions(id) ON DELETE SET NULL;

ALTER TABLE ONLY browser_session_events
    ADD CONSTRAINT browser_session_events_session_id_fkey FOREIGN KEY (session_id) REFERENCES browser_sessions(id) ON DELETE CASCADE;

ALTER TABLE ONLY browser_session_secrets
    ADD CONSTRAINT browser_session_secrets_session_id_fkey FOREIGN KEY (session_id) REFERENCES browser_sessions(id) ON DELETE CASCADE;

ALTER TABLE ONLY browser_session_tokens
    ADD CONSTRAINT browser_session_tokens_agent_grant_id_fkey FOREIGN KEY (agent_grant_id) REFERENCES oauth_grants(id) ON DELETE CASCADE;

ALTER TABLE ONLY browser_session_tokens
    ADD CONSTRAINT browser_session_tokens_api_key_id_fkey FOREIGN KEY (api_key_id) REFERENCES api_keys(id) ON DELETE SET NULL;

ALTER TABLE ONLY browser_session_tokens
    ADD CONSTRAINT browser_session_tokens_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY browser_session_tokens
    ADD CONSTRAINT browser_session_tokens_session_id_fkey FOREIGN KEY (session_id) REFERENCES browser_sessions(id) ON DELETE CASCADE;

ALTER TABLE ONLY browser_sessions
    ADD CONSTRAINT browser_sessions_agent_grant_id_fkey FOREIGN KEY (agent_grant_id) REFERENCES oauth_grants(id) ON DELETE SET NULL;

ALTER TABLE ONLY browser_sessions
    ADD CONSTRAINT browser_sessions_agent_run_id_fkey FOREIGN KEY (agent_run_id) REFERENCES agent_runs(id) ON DELETE SET NULL;

ALTER TABLE ONLY browser_sessions
    ADD CONSTRAINT browser_sessions_api_key_id_fkey FOREIGN KEY (api_key_id) REFERENCES api_keys(id) ON DELETE SET NULL;

ALTER TABLE ONLY browser_sessions
    ADD CONSTRAINT browser_sessions_browser_file_id_fkey FOREIGN KEY (browser_file_id) REFERENCES browser_files(id) ON DELETE SET NULL;

ALTER TABLE ONLY browser_sessions
    ADD CONSTRAINT browser_sessions_driver_id_fkey FOREIGN KEY (driver_id) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY browser_sessions
    ADD CONSTRAINT browser_sessions_location_id_fkey FOREIGN KEY (location_id) REFERENCES locations(id) DEFERRABLE INITIALLY DEFERRED;

ALTER TABLE ONLY browser_sessions
    ADD CONSTRAINT browser_sessions_profile_id_fkey FOREIGN KEY (profile_id) REFERENCES browser_profiles(id) ON DELETE SET NULL;

ALTER TABLE ONLY browser_sessions
    ADD CONSTRAINT browser_sessions_project_id_tunnel_id_fkey FOREIGN KEY (project_id, tunnel_id) REFERENCES tunnels(project_id, id) ON DELETE SET NULL (tunnel_id);

ALTER TABLE ONLY jobs
    ADD CONSTRAINT jobs_recording_id_fkey FOREIGN KEY (browser_session_id) REFERENCES browser_sessions(id) ON DELETE CASCADE;

ALTER TABLE ONLY jobs
    ADD CONSTRAINT jobs_suite_unit_id_fkey FOREIGN KEY (suite_unit_id) REFERENCES suite_units(id) ON DELETE CASCADE;

ALTER TABLE ONLY manifest_projects
    ADD CONSTRAINT manifest_projects_org_id_digest_fkey FOREIGN KEY (org_id, digest) REFERENCES manifests(org_id, digest) ON DELETE CASCADE;

ALTER TABLE ONLY manifest_projects
    ADD CONSTRAINT manifest_projects_org_id_project_id_fkey FOREIGN KEY (org_id, project_id) REFERENCES projects(org_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY manifests
    ADD CONSTRAINT manifests_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY browser_sessions
    ADD CONSTRAINT recordings_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY browser_sessions
    ADD CONSTRAINT recordings_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY browser_sessions
    ADD CONSTRAINT recordings_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY suite_channels
    ADD CONSTRAINT suite_channels_suite_id_fkey FOREIGN KEY (suite_id) REFERENCES suites(id) ON DELETE CASCADE;

ALTER TABLE ONLY suite_runs
    ADD CONSTRAINT suite_runs_api_key_id_fkey FOREIGN KEY (api_key_id) REFERENCES api_keys(id) ON DELETE SET NULL;

ALTER TABLE ONLY suite_runs
    ADD CONSTRAINT suite_runs_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY suite_runs
    ADD CONSTRAINT suite_runs_location_id_fkey FOREIGN KEY (location_id) REFERENCES locations(id) DEFERRABLE INITIALLY DEFERRED;

ALTER TABLE ONLY suite_runs
    ADD CONSTRAINT suite_runs_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY suite_runs
    ADD CONSTRAINT suite_runs_prioritized_from_fkey FOREIGN KEY (prioritized_from) REFERENCES suite_runs(id) ON DELETE SET NULL;

ALTER TABLE ONLY suite_runs
    ADD CONSTRAINT suite_runs_project_id_environment_id_fkey FOREIGN KEY (project_id, environment_id) REFERENCES environments(project_id, id) ON DELETE SET NULL (environment_id);

ALTER TABLE ONLY suite_runs
    ADD CONSTRAINT suite_runs_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY suite_runs
    ADD CONSTRAINT suite_runs_project_id_tunnel_id_fkey FOREIGN KEY (project_id, tunnel_id) REFERENCES tunnels(project_id, id) ON DELETE SET NULL (tunnel_id);

ALTER TABLE ONLY suite_runs
    ADD CONSTRAINT suite_runs_rerun_of_fkey FOREIGN KEY (rerun_of) REFERENCES suite_runs(id) ON DELETE SET NULL;

ALTER TABLE ONLY suite_runs
    ADD CONSTRAINT suite_runs_suite_id_fkey FOREIGN KEY (suite_id) REFERENCES suites(id) ON DELETE CASCADE;

ALTER TABLE ONLY suite_runs
    ADD CONSTRAINT suite_runs_trust_policy_id_fkey FOREIGN KEY (trust_policy_id) REFERENCES trust_policies(id) ON DELETE SET NULL;

ALTER TABLE ONLY suite_test_triage
    ADD CONSTRAINT suite_test_triage_api_key_id_fkey FOREIGN KEY (api_key_id) REFERENCES api_keys(id) ON DELETE SET NULL;

ALTER TABLE ONLY suite_test_triage
    ADD CONSTRAINT suite_test_triage_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY suite_test_triage
    ADD CONSTRAINT suite_test_triage_suite_run_id_fkey FOREIGN KEY (suite_run_id) REFERENCES suite_runs(id) ON DELETE CASCADE;

ALTER TABLE ONLY suite_test_triage
    ADD CONSTRAINT suite_test_triage_test_id_fkey FOREIGN KEY (test_id) REFERENCES tests(id) ON DELETE CASCADE;

ALTER TABLE ONLY suite_test_triage
    ADD CONSTRAINT suite_test_triage_updated_by_fkey FOREIGN KEY (updated_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY suite_unit_events
    ADD CONSTRAINT suite_unit_events_suite_unit_id_fkey FOREIGN KEY (suite_unit_id) REFERENCES suite_units(id) ON DELETE CASCADE;

ALTER TABLE ONLY suite_units
    ADD CONSTRAINT suite_units_replaces_fkey FOREIGN KEY (replaces) REFERENCES suite_units(id) ON DELETE SET NULL;

ALTER TABLE ONLY suite_units
    ADD CONSTRAINT suite_units_runner_id_fkey FOREIGN KEY (runner_id) REFERENCES runners(id) ON DELETE SET NULL;

ALTER TABLE ONLY suite_units
    ADD CONSTRAINT suite_units_suite_run_id_fkey FOREIGN KEY (suite_run_id) REFERENCES suite_runs(id) ON DELETE CASCADE;

ALTER TABLE ONLY suites
    ADD CONSTRAINT suites_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY suites
    ADD CONSTRAINT suites_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY test_mutes
    ADD CONSTRAINT test_mutes_api_key_id_fkey FOREIGN KEY (api_key_id) REFERENCES api_keys(id) ON DELETE SET NULL;

ALTER TABLE ONLY test_mutes
    ADD CONSTRAINT test_mutes_muted_by_fkey FOREIGN KEY (muted_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY test_mutes
    ADD CONSTRAINT test_mutes_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY test_mutes
    ADD CONSTRAINT test_mutes_test_id_fkey FOREIGN KEY (test_id) REFERENCES tests(id) ON DELETE CASCADE;

ALTER TABLE ONLY test_results
    ADD CONSTRAINT test_results_location_id_fkey FOREIGN KEY (location_id) REFERENCES locations(id) ON DELETE SET NULL;

ALTER TABLE ONLY test_results
    ADD CONSTRAINT test_results_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY test_results
    ADD CONSTRAINT test_results_runner_id_fkey FOREIGN KEY (runner_id) REFERENCES runners(id) ON DELETE SET NULL;

ALTER TABLE ONLY test_results
    ADD CONSTRAINT test_results_suite_run_id_fkey FOREIGN KEY (suite_run_id) REFERENCES suite_runs(id) ON DELETE CASCADE;

ALTER TABLE ONLY test_results
    ADD CONSTRAINT test_results_suite_unit_id_fkey FOREIGN KEY (suite_unit_id) REFERENCES suite_units(id) ON DELETE CASCADE;

ALTER TABLE ONLY test_results
    ADD CONSTRAINT test_results_test_id_fkey FOREIGN KEY (test_id) REFERENCES tests(id) ON DELETE CASCADE;

ALTER TABLE ONLY tests
    ADD CONSTRAINT tests_check_id_fkey FOREIGN KEY (check_id) REFERENCES checks(id) ON DELETE CASCADE;

ALTER TABLE ONLY tests
    ADD CONSTRAINT tests_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY tests
    ADD CONSTRAINT tests_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY tunnel_streams
    ADD CONSTRAINT tunnel_streams_session_id_fkey FOREIGN KEY (session_id) REFERENCES browser_sessions(id) ON DELETE SET NULL;

ALTER TABLE ONLY tunnel_streams
    ADD CONSTRAINT tunnel_streams_suite_run_id_fkey FOREIGN KEY (suite_run_id) REFERENCES suite_runs(id) ON DELETE SET NULL;

ALTER TABLE ONLY visual_baselines
    ADD CONSTRAINT visual_baselines_approved_by_fkey FOREIGN KEY (approved_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY visual_baselines
    ADD CONSTRAINT visual_baselines_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY visual_baselines
    ADD CONSTRAINT visual_baselines_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY visual_baselines
    ADD CONSTRAINT visual_baselines_test_id_fkey FOREIGN KEY (test_id) REFERENCES tests(id) ON DELETE CASCADE;

ALTER TABLE ONLY visual_comparisons
    ADD CONSTRAINT visual_comparisons_check_id_fkey FOREIGN KEY (check_id) REFERENCES checks(id) ON DELETE CASCADE;

ALTER TABLE ONLY visual_comparisons
    ADD CONSTRAINT visual_comparisons_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY visual_comparisons
    ADD CONSTRAINT visual_comparisons_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY visual_comparisons
    ADD CONSTRAINT visual_comparisons_reviewed_by_fkey FOREIGN KEY (reviewed_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY visual_comparisons
    ADD CONSTRAINT visual_comparisons_suite_run_id_fkey FOREIGN KEY (suite_run_id) REFERENCES suite_runs(id) ON DELETE CASCADE;

ALTER TABLE ONLY visual_comparisons
    ADD CONSTRAINT visual_comparisons_test_id_fkey FOREIGN KEY (test_id) REFERENCES tests(id) ON DELETE CASCADE;

ALTER TABLE ONLY visual_comparisons
    ADD CONSTRAINT visual_comparisons_test_result_id_fkey FOREIGN KEY (test_result_id) REFERENCES test_results(id) ON DELETE CASCADE;

ALTER TABLE ONLY visual_masks
    ADD CONSTRAINT visual_masks_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY visual_masks
    ADD CONSTRAINT visual_masks_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY visual_masks
    ADD CONSTRAINT visual_masks_test_id_fkey FOREIGN KEY (test_id) REFERENCES tests(id) ON DELETE CASCADE;

ALTER TABLE ONLY visual_masks
    ADD CONSTRAINT visual_masks_updated_by_fkey FOREIGN KEY (updated_by) REFERENCES users(id) ON DELETE SET NULL;

-- Triggers

CREATE TRIGGER jobs_requirements BEFORE INSERT ON jobs FOR EACH ROW EXECUTE FUNCTION job_requirements();
