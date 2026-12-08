-- v0.1.0 baseline (6/6): observability, org AI config, audit streaming, usage rollups, and normalized billing.

-- Tables

CREATE TABLE ai_calls (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid,
    feature text NOT NULL,
    subject_id uuid,
    model text NOT NULL,
    input_tokens bigint NOT NULL,
    output_tokens bigint NOT NULL,
    cache_read_tokens bigint NOT NULL,
    cache_write_tokens bigint NOT NULL,
    cost_micros bigint NOT NULL,
    stop_reason text,
    request_id text,
    latency_ms integer NOT NULL,
    at timestamp with time zone DEFAULT now() NOT NULL,
    own_key boolean DEFAULT false NOT NULL,
    overage_micros bigint DEFAULT 0 NOT NULL,
    overage_reported boolean DEFAULT false NOT NULL,
    CONSTRAINT ai_calls_feature_check CHECK ((feature = ANY (ARRAY['diagnosis'::text, 'agent'::text, 'triage'::text]))),
    CONSTRAINT ai_calls_overage_micros_check CHECK ((overage_micros >= 0))
);

CREATE TABLE audit_batches (
    id uuid DEFAULT uuidv7() NOT NULL,
    destination_id uuid NOT NULL,
    hour timestamp with time zone,
    part integer,
    object_key text,
    ack_channel uuid,
    sent_at timestamp with time zone,
    ack_id bigint,
    confirmed_at timestamp with time zone,
    resends integer DEFAULT 0 NOT NULL,
    dropped_at timestamp with time zone,
    entries integer NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    delivered_at timestamp with time zone
);

CREATE TABLE audit_deliveries (
    destination_id uuid NOT NULL,
    entry_id uuid NOT NULL,
    hour timestamp with time zone NOT NULL,
    entry jsonb NOT NULL,
    batch_id uuid
);

CREATE TABLE audit_destination_gaps (
    id uuid DEFAULT uuidv7() NOT NULL,
    destination_id uuid NOT NULL,
    reason text NOT NULL,
    starts_at timestamp with time zone NOT NULL,
    ends_at timestamp with time zone,
    dropped bigint DEFAULT 0 NOT NULL,
    CONSTRAINT audit_destination_gaps_reason_check CHECK ((reason = ANY (ARRAY['paused'::text, 'failing'::text, 'over_cap'::text])))
);

CREATE TABLE audit_destinations (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    name text NOT NULL,
    kind text NOT NULL,
    config jsonb NOT NULL,
    secret bytea NOT NULL,
    enabled boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    leased_until timestamp with time zone,
    next_attempt_at timestamp with time zone DEFAULT now() NOT NULL,
    attempts integer DEFAULT 0 NOT NULL,
    failing_since timestamp with time zone,
    last_error text,
    last_delivered_at timestamp with time zone,
    deleted_at timestamp with time zone,
    paused_reason text,
    dropped_through uuid,
    CONSTRAINT audit_destinations_kind_check CHECK ((kind = ANY (ARRAY['s3'::text, 'splunk'::text, 'webhook'::text, 'datadog'::text, 'elastic'::text]))),
    CONSTRAINT audit_destinations_name_check CHECK (((length(name) >= 1) AND (length(name) <= 80))),
    CONSTRAINT audit_destinations_paused_reason_check CHECK ((paused_reason = ANY (ARRAY['failing'::text, 'over_cap'::text])))
);

CREATE TABLE audit_log (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    actor_user uuid,
    actor_key uuid,
    action text NOT NULL,
    target text DEFAULT ''::text NOT NULL,
    data jsonb DEFAULT '{}'::jsonb NOT NULL,
    ip inet,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    actor_name text,
    actor_email text,
    actor_key_name text,
    auth_method text DEFAULT 'system'::text NOT NULL,
    mcp_client text,
    user_agent text,
    project_id uuid,
    agent_run_id uuid,
    CONSTRAINT audit_log_auth_method_check CHECK ((auth_method = ANY (ARRAY['session'::text, 'api_key'::text, 'mcp'::text, 'password'::text, 'github'::text, 'google'::text, 'sso'::text, 'scim'::text, 'system'::text, 'oidc'::text, 'link'::text, 'inbound'::text, 'share_link'::text, 'phone'::text, 'agent'::text, 'passkey'::text])))
);

CREATE TABLE billing_cancellations (
    subscription text NOT NULL,
    org_id uuid NOT NULL,
    status text DEFAULT 'pending'::text NOT NULL,
    attempts integer DEFAULT 0 NOT NULL,
    next_attempt_at timestamp with time zone DEFAULT now() NOT NULL,
    last_error text,
    requested_at timestamp with time zone DEFAULT now() NOT NULL,
    done_at timestamp with time zone,
    CONSTRAINT billing_cancellations_status_check CHECK ((status = ANY (ARRAY['pending'::text, 'done'::text, 'rejected'::text])))
);

CREATE TABLE billing_notices (
    org_id uuid NOT NULL,
    period_start timestamp with time zone NOT NULL,
    kind text NOT NULL,
    sent_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE billing_pacing (
    id boolean DEFAULT true NOT NULL,
    interval_ms integer DEFAULT 100 NOT NULL,
    next_send_at timestamp with time zone DEFAULT now() NOT NULL,
    limited_at timestamp with time zone,
    limited_reason text,
    CONSTRAINT billing_pacing_id_check CHECK (id),
    CONSTRAINT billing_pacing_interval_ms_check CHECK ((interval_ms > 0))
);

CREATE TABLE billing_usage_reports (
    org_id uuid NOT NULL,
    hour timestamp with time zone NOT NULL,
    seconds bigint DEFAULT 0 NOT NULL,
    customer text NOT NULL,
    status text DEFAULT 'pending'::text NOT NULL,
    attempts integer DEFAULT 0 NOT NULL,
    key_generation integer DEFAULT 0 NOT NULL,
    next_attempt_at timestamp with time zone DEFAULT now() NOT NULL,
    last_error text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    sent_at timestamp with time zone,
    meter text DEFAULT 'browser'::text NOT NULL,
    micros bigint DEFAULT 0 NOT NULL,
    CONSTRAINT billing_usage_reports_meter_check CHECK ((meter = ANY (ARRAY['browser'::text, 'agent'::text]))),
    CONSTRAINT billing_usage_reports_quantity CHECK ((((meter = 'browser'::text) AND (seconds > 0) AND (micros = 0)) OR ((meter = 'agent'::text) AND (micros > 0) AND (seconds = 0)))),
    CONSTRAINT billing_usage_reports_status_check CHECK ((status = ANY (ARRAY['pending'::text, 'sent'::text, 'rejected'::text])))
);

CREATE TABLE org_ai_config (
    org_id uuid NOT NULL,
    provider text NOT NULL,
    auth_mode text DEFAULT 'api_key'::text NOT NULL,
    model text,
    agent_model text,
    triage_model text,
    base_url text,
    aws_region text,
    credentials_encrypted bytea,
    credential_hint text,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT org_ai_config_auth_mode_check CHECK ((auth_mode = ANY (ARRAY['none'::text, 'api_key'::text, 'bearer'::text, 'sigv4'::text]))),
    CONSTRAINT org_ai_config_check CHECK ((((provider = 'anthropic'::text) AND (auth_mode = 'api_key'::text)) OR ((provider = 'openai'::text) AND (auth_mode = ANY (ARRAY['api_key'::text, 'none'::text]))) OR ((provider = 'bedrock'::text) AND (auth_mode = ANY (ARRAY['bearer'::text, 'sigv4'::text]))))),
    CONSTRAINT org_ai_config_check1 CHECK ((((auth_mode = 'none'::text) AND (credentials_encrypted IS NULL)) OR ((auth_mode <> 'none'::text) AND (credentials_encrypted IS NOT NULL)))),
    CONSTRAINT org_ai_config_provider_check CHECK ((provider = ANY (ARRAY['anthropic'::text, 'openai'::text, 'bedrock'::text])))
);

CREATE TABLE org_observability (
    org_id uuid NOT NULL,
    trace_propagation boolean DEFAULT true NOT NULL,
    trace_state text,
    trace_url_template text,
    otlp_endpoint text,
    otlp_headers bytea,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    otlp_export_metrics boolean DEFAULT false NOT NULL,
    otlp_export_step_spans boolean DEFAULT true NOT NULL
);

CREATE TABLE organization_billing (
    org_id uuid NOT NULL,
    assigned_plan text,
    billing_plan text,
    plan text GENERATED ALWAYS AS (COALESCE(assigned_plan, billing_plan, 'free'::text)) STORED NOT NULL,
    stripe_customer_id text,
    stripe_subscription_id text,
    billing_status text,
    billing_period_start timestamp with time zone,
    billing_period_end timestamp with time zone,
    billing_trial_end timestamp with time zone,
    billing_cancel_at timestamp with time zone,
    billing_usage_from timestamp with time zone,
    billing_usage_until timestamp with time zone,
    billing_billable_from timestamp with time zone,
    billing_past_due_since timestamp with time zone,
    spend_limit_cents bigint,
    browser_blocked_until timestamp with time zone,
    browser_block_reason text,
    billing_agent_metered boolean DEFAULT false NOT NULL,
    CONSTRAINT organization_billing_pkey PRIMARY KEY (org_id),
    CONSTRAINT organization_billing_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE,
    CONSTRAINT organization_billing_stripe_customer_id_key UNIQUE (stripe_customer_id),
    CONSTRAINT organization_billing_stripe_subscription_id_key UNIQUE (stripe_subscription_id),
    CONSTRAINT organization_billing_assigned_plan_check CHECK ((assigned_plan = ANY (ARRAY['pro'::text, 'team'::text, 'enterprise'::text]))),
    CONSTRAINT organization_billing_billing_plan_check CHECK ((billing_plan = ANY (ARRAY['pro'::text, 'team'::text]))),
    CONSTRAINT organization_billing_browser_block_reason_check CHECK ((browser_block_reason = ANY (ARRAY['allowance'::text, 'trial_allowance'::text, 'spend_limit'::text]))),
    CONSTRAINT organization_billing_spend_limit_cents_check CHECK ((spend_limit_cents >= 0)),
    CONSTRAINT organization_billing_block_check CHECK (((browser_blocked_until IS NULL) = (browser_block_reason IS NULL)))
);

CREATE TABLE usage_hourly (
    org_id uuid NOT NULL,
    hour timestamp with time zone NOT NULL,
    location_id uuid NOT NULL,
    public boolean NOT NULL,
    kind text NOT NULL,
    browser text DEFAULT ''::text NOT NULL,
    jobs integer DEFAULT 0 NOT NULL,
    worker_ms bigint DEFAULT 0 NOT NULL,
    platform_jobs integer DEFAULT 0 NOT NULL,
    reported_ms bigint DEFAULT 0 NOT NULL
);

CREATE TABLE usage_hours (
    hour timestamp with time zone NOT NULL,
    closed_at timestamp with time zone
);

CREATE TABLE usage_org_hourly (
    org_id uuid NOT NULL,
    hour timestamp with time zone NOT NULL,
    runs integer DEFAULT 0 NOT NULL,
    test_results integer DEFAULT 0 NOT NULL,
    peak_sessions integer DEFAULT 0 NOT NULL
);

CREATE TABLE usage_pool_hourly (
    org_id uuid NOT NULL,
    hour timestamp with time zone NOT NULL,
    location_id uuid NOT NULL,
    public boolean NOT NULL,
    peak_slots integer DEFAULT 0 NOT NULL,
    slot_ms bigint DEFAULT 0 NOT NULL
);

-- Constraints

ALTER TABLE ONLY ai_calls
    ADD CONSTRAINT ai_calls_pkey PRIMARY KEY (id);

ALTER TABLE ONLY audit_batches
    ADD CONSTRAINT audit_batches_destination_id_hour_part_key UNIQUE (destination_id, hour, part);

ALTER TABLE ONLY audit_batches
    ADD CONSTRAINT audit_batches_pkey PRIMARY KEY (id);

ALTER TABLE ONLY audit_deliveries
    ADD CONSTRAINT audit_deliveries_pkey PRIMARY KEY (destination_id, entry_id);

ALTER TABLE ONLY audit_destination_gaps
    ADD CONSTRAINT audit_destination_gaps_pkey PRIMARY KEY (id);

ALTER TABLE ONLY audit_destinations
    ADD CONSTRAINT audit_destinations_org_id_id_key UNIQUE (org_id, id);

ALTER TABLE ONLY audit_destinations
    ADD CONSTRAINT audit_destinations_pkey PRIMARY KEY (id);

ALTER TABLE ONLY audit_log
    ADD CONSTRAINT audit_log_pkey PRIMARY KEY (id);

ALTER TABLE ONLY billing_cancellations
    ADD CONSTRAINT billing_cancellations_pkey PRIMARY KEY (subscription);

ALTER TABLE ONLY billing_notices
    ADD CONSTRAINT billing_notices_pkey PRIMARY KEY (org_id, period_start, kind);

ALTER TABLE ONLY billing_pacing
    ADD CONSTRAINT billing_pacing_pkey PRIMARY KEY (id);

ALTER TABLE ONLY billing_usage_reports
    ADD CONSTRAINT billing_usage_reports_pkey PRIMARY KEY (org_id, hour, meter);

ALTER TABLE ONLY org_ai_config
    ADD CONSTRAINT org_ai_config_pkey PRIMARY KEY (org_id);

ALTER TABLE ONLY org_observability
    ADD CONSTRAINT org_observability_pkey PRIMARY KEY (org_id);

ALTER TABLE ONLY usage_hourly
    ADD CONSTRAINT usage_hourly_pkey PRIMARY KEY (org_id, hour, location_id, kind, browser);

ALTER TABLE ONLY usage_hours
    ADD CONSTRAINT usage_hours_pkey PRIMARY KEY (hour);

ALTER TABLE ONLY usage_org_hourly
    ADD CONSTRAINT usage_org_hourly_pkey PRIMARY KEY (org_id, hour);

ALTER TABLE ONLY usage_pool_hourly
    ADD CONSTRAINT usage_pool_hourly_pkey PRIMARY KEY (org_id, hour, location_id);

-- Functions

CREATE FUNCTION audit_entry_json(a audit_log) RETURNS jsonb
    LANGUAGE sql STABLE
    AS $$
  SELECT jsonb_build_object(
    'id', a.id,
    'createdAt', a.created_at,
    'action', a.action,
    'target', a.target,
    'data', a.data,
    'actor', jsonb_build_object(
      'kind', CASE WHEN a.agent_run_id IS NOT NULL THEN 'agent'
                   WHEN a.actor_key IS NOT NULL THEN 'api_key'
                   WHEN a.actor_user IS NOT NULL THEN 'user' ELSE 'system' END,
      'id', coalesce(a.actor_key, a.actor_user),
      'name', coalesce(a.actor_name, a.actor_key_name),
      'email', a.actor_email,
      'keyName', a.actor_key_name,
      'authMethod', a.auth_method,
      'mcpClient', a.mcp_client,
      'agentRunId', a.agent_run_id,
      'ip', host(a.ip),
      'userAgent', a.user_agent))
$$;

CREATE FUNCTION org_key_uses(key uuid) RETURNS bigint
    LANGUAGE sql STABLE
    AS $$
  SELECT (SELECT count(*) FROM variables WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM variable_versions WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM browser_files WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM alert_channels WHERE substring(config FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM org_observability WHERE substring(otlp_headers FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM secret_stores WHERE substring(credential FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM sso_connections WHERE substring(client_secret FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM status_subscribers WHERE substring(webhook_url FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM status_subscribers WHERE substring(webhook_secret FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM status_subscribers WHERE substring(token_sealed FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM browser_session_secrets WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM browser_profiles WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM saml_sp_keys WHERE substring(private_key FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM audit_destinations WHERE substring(secret FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM org_ai_config WHERE substring(credentials_encrypted FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM project_signing_keys WHERE substring(private_key_encrypted FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM change_event_sources WHERE substring(secret_ciphertext FROM 2 FOR 16) = uuid_send(key))
$$;

CREATE FUNCTION shared_room(org uuid, held_cpu bigint, held_browser bigint, plans text[], cpu_caps bigint[], browser_caps bigint[]) RETURNS TABLE(cpu bigint, browser bigint)
    LANGUAGE sql STABLE
    AS $$
  SELECT greatest(p.cpu - held_cpu, 0), greatest(p.browser - held_browser, 0)
  FROM organizations o
  LEFT JOIN organization_billing b ON b.org_id = o.id
  JOIN unnest(plans, cpu_caps, browser_caps) AS p(plan, cpu, browser) ON p.plan = COALESCE(b.plan, 'free')
  WHERE o.id = org
$$;

-- Indexes

CREATE INDEX ai_calls_org_at ON ai_calls USING btree (org_id, at);

CREATE INDEX ai_calls_overage_due ON ai_calls USING btree (at) WHERE ((overage_micros > 0) AND (NOT overage_reported));

CREATE INDEX ai_calls_subject ON ai_calls USING btree (subject_id) WHERE (subject_id IS NOT NULL);

CREATE INDEX audit_batches_delivered ON audit_batches USING btree (delivered_at) WHERE (delivered_at IS NOT NULL);

CREATE INDEX audit_batches_open ON audit_batches USING btree (destination_id, id) WHERE (delivered_at IS NULL);

CREATE INDEX audit_deliveries_batch ON audit_deliveries USING btree (batch_id) WHERE (batch_id IS NOT NULL);

CREATE INDEX audit_deliveries_pending ON audit_deliveries USING btree (destination_id, hour, entry_id) WHERE (batch_id IS NULL);

CREATE INDEX audit_destination_gaps_destination ON audit_destination_gaps USING btree (destination_id, starts_at DESC);

CREATE UNIQUE INDEX audit_destination_gaps_open ON audit_destination_gaps USING btree (destination_id) WHERE (ends_at IS NULL);

CREATE INDEX audit_destinations_deleted ON audit_destinations USING btree (deleted_at) WHERE (deleted_at IS NOT NULL);

CREATE UNIQUE INDEX audit_destinations_name ON audit_destinations USING btree (org_id, lower(name)) WHERE (deleted_at IS NULL);

CREATE INDEX audit_log_actor ON audit_log USING btree (org_id, COALESCE(actor_user, actor_key), id DESC);

CREATE INDEX audit_log_org ON audit_log USING btree (org_id, id DESC);

CREATE INDEX audit_log_project ON audit_log USING btree (project_id, id DESC) WHERE (project_id IS NOT NULL);

CREATE INDEX audit_log_target ON audit_log USING btree (org_id, target, id DESC);

CREATE INDEX billing_cancellations_due ON billing_cancellations USING btree (next_attempt_at) WHERE (status = 'pending'::text);

CREATE INDEX billing_usage_reports_due ON billing_usage_reports USING btree (next_attempt_at) WHERE (status = 'pending'::text);

CREATE INDEX billing_usage_reports_rejected ON billing_usage_reports USING btree (hour) WHERE (status = 'rejected'::text);

CREATE INDEX usage_hourly_unreported ON usage_hourly USING btree (hour) WHERE (public AND (browser <> ''::text) AND (worker_ms > reported_ms));

CREATE INDEX usage_hours_open ON usage_hours USING btree (hour) WHERE (closed_at IS NULL);

-- Foreign Keys

ALTER TABLE ONLY ai_calls
    ADD CONSTRAINT ai_calls_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY ai_calls
    ADD CONSTRAINT ai_calls_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE SET NULL;

ALTER TABLE ONLY audit_batches
    ADD CONSTRAINT audit_batches_destination_id_fkey FOREIGN KEY (destination_id) REFERENCES audit_destinations(id) ON DELETE CASCADE;

ALTER TABLE ONLY audit_deliveries
    ADD CONSTRAINT audit_deliveries_batch_id_fkey FOREIGN KEY (batch_id) REFERENCES audit_batches(id) ON DELETE CASCADE;

ALTER TABLE ONLY audit_deliveries
    ADD CONSTRAINT audit_deliveries_destination_id_fkey FOREIGN KEY (destination_id) REFERENCES audit_destinations(id) ON DELETE CASCADE;

ALTER TABLE ONLY audit_destination_gaps
    ADD CONSTRAINT audit_destination_gaps_destination_id_fkey FOREIGN KEY (destination_id) REFERENCES audit_destinations(id) ON DELETE CASCADE;

ALTER TABLE ONLY audit_destinations
    ADD CONSTRAINT audit_destinations_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY audit_log
    ADD CONSTRAINT audit_log_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY billing_notices
    ADD CONSTRAINT billing_notices_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY org_ai_config
    ADD CONSTRAINT org_ai_config_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY org_observability
    ADD CONSTRAINT org_observability_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY usage_hourly
    ADD CONSTRAINT usage_hourly_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY usage_org_hourly
    ADD CONSTRAINT usage_org_hourly_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY usage_pool_hourly
    ADD CONSTRAINT usage_pool_hourly_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

-- Seed Data

INSERT INTO billing_pacing DEFAULT VALUES
ON CONFLICT DO NOTHING;
