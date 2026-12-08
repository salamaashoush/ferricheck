-- v0.1.0 baseline (5/6): alerting, on-call schedules, escalations, incidents, notifications, and status pages.

-- Tables

CREATE TABLE alert_channels (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    kind text NOT NULL,
    name text NOT NULL,
    config bytea NOT NULL,
    summary text DEFAULT ''::text NOT NULL,
    enabled boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    events text[] DEFAULT '{}'::text[] NOT NULL,
    disabled_reason text,
    deleted_at timestamp with time zone,
    deleted_by uuid,
    failing_since timestamp with time zone,
    inbound_at timestamp with time zone,
    CONSTRAINT alert_channels_kind_check CHECK ((kind = ANY (ARRAY['email'::text, 'slack'::text, 'webhook'::text, 'pagerduty'::text, 'discord'::text, 'teams'::text, 'jsm'::text, 'incident_io'::text, 'servicenow'::text, 'jira'::text])))
);

CREATE TABLE alert_routes (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    channel_id uuid,
    project_id uuid,
    check_id uuid,
    events text[] DEFAULT '{opened,resolved}'::text[] NOT NULL,
    policy_id uuid,
    tags text[] DEFAULT '{}'::text[] NOT NULL,
    key text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    severities text[] DEFAULT '{critical,major,minor}'::text[] NOT NULL,
    subject text DEFAULT 'incidents'::text NOT NULL,
    fallback boolean DEFAULT false NOT NULL,
    CONSTRAINT alert_routes_check_scope CHECK (((check_id IS NULL) OR ((project_id IS NOT NULL) AND (cardinality(tags) = 0)))),
    CONSTRAINT alert_routes_fallback CHECK (((NOT fallback) OR ((project_id IS NULL) AND (check_id IS NULL) AND (cardinality(tags) = 0) AND (subject = 'incidents'::text) AND (key IS NULL)))),
    CONSTRAINT alert_routes_infrastructure CHECK (((subject = 'incidents'::text) OR ((check_id IS NULL) AND (cardinality(tags) = 0) AND (policy_id IS NULL)))),
    CONSTRAINT alert_routes_key_check CHECK ((key ~ '^[a-z0-9][a-z0-9_-]{0,62}$'::text)),
    CONSTRAINT alert_routes_key_in_project CHECK (((key IS NULL) OR (project_id IS NOT NULL))),
    CONSTRAINT alert_routes_severities CHECK (((cardinality(severities) > 0) AND (severities <@ '{critical,major,minor}'::text[]))),
    CONSTRAINT alert_routes_subject CHECK ((subject = ANY (ARRAY['incidents'::text, 'infrastructure'::text]))),
    CONSTRAINT alert_routes_target CHECK (((num_nonnulls(channel_id, policy_id) = 1) OR (fallback AND (num_nonnulls(channel_id, policy_id) = 0))))
);

CREATE TABLE calendar_tokens (
    user_id uuid NOT NULL,
    token_hash bytea NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    minted_from inet
);

CREATE TABLE escalation_policies (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    name text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    repeat_count smallint DEFAULT 0 NOT NULL,
    repeat_after_minutes integer DEFAULT 30 NOT NULL,
    ack_timeout_minutes integer,
    CONSTRAINT escalation_policies_ack_timeout_minutes_check CHECK (((ack_timeout_minutes >= 30) AND (ack_timeout_minutes <= 4320))),
    CONSTRAINT escalation_policies_repeat_after_minutes_check CHECK (((repeat_after_minutes >= 1) AND (repeat_after_minutes <= 1440))),
    CONSTRAINT escalation_policies_repeat_count_check CHECK (((repeat_count >= 0) AND (repeat_count <= 9)))
);

CREATE TABLE escalation_recipients (
    id uuid DEFAULT uuidv7() NOT NULL,
    run_id uuid NOT NULL,
    channel_id uuid,
    paged_at timestamp with time zone DEFAULT now() NOT NULL,
    admins boolean DEFAULT false NOT NULL,
    user_id uuid,
    CONSTRAINT escalation_recipients_one CHECK (((num_nonnulls(channel_id, user_id) + (admins)::integer) = 1))
);

CREATE TABLE escalation_runs (
    id uuid DEFAULT uuidv7() NOT NULL,
    incident_id uuid NOT NULL,
    route_id uuid,
    plan jsonb NOT NULL,
    round smallint DEFAULT 0 NOT NULL,
    next_step smallint DEFAULT 0 NOT NULL,
    due_at timestamp with time zone,
    held boolean DEFAULT false NOT NULL,
    acknowledged_at timestamp with time zone,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    stopped_for uuid
);

CREATE TABLE escalation_steps (
    policy_id uuid NOT NULL,
    "position" smallint NOT NULL,
    delay_minutes integer NOT NULL,
    CONSTRAINT escalation_steps_delay_minutes_check CHECK (((delay_minutes >= 0) AND (delay_minutes <= 1440))),
    CONSTRAINT escalation_steps_position_check CHECK (("position" >= 0))
);

CREATE TABLE escalation_targets (
    policy_id uuid NOT NULL,
    "position" smallint NOT NULL,
    ordinal smallint NOT NULL,
    org_id uuid NOT NULL,
    channel_id uuid,
    schedule_id uuid,
    user_id uuid,
    CONSTRAINT escalation_targets_one CHECK ((num_nonnulls(channel_id, schedule_id, user_id) = 1))
);

CREATE TABLE incident_events (
    id uuid DEFAULT uuidv7() NOT NULL,
    incident_id uuid NOT NULL,
    kind text NOT NULL,
    body text DEFAULT ''::text NOT NULL,
    author_id uuid,
    run_id uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    key boolean DEFAULT false NOT NULL,
    agent_run_id uuid
);

CREATE TABLE incident_follow_ups (
    id uuid DEFAULT uuidv7() NOT NULL,
    incident_id uuid NOT NULL,
    title text NOT NULL,
    owner_id uuid,
    due_on date,
    state text DEFAULT 'open'::text NOT NULL,
    link text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    closed_at timestamp with time zone,
    CONSTRAINT incident_follow_ups_check CHECK (((state = 'open'::text) = (closed_at IS NULL))),
    CONSTRAINT incident_follow_ups_state_check CHECK ((state = ANY (ARRAY['open'::text, 'done'::text, 'wont_do'::text]))),
    CONSTRAINT incident_follow_ups_title_check CHECK (((length(title) >= 1) AND (length(title) <= 200)))
);

CREATE TABLE incident_links (
    incident_id uuid NOT NULL,
    channel_id uuid NOT NULL,
    external_key text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE incident_postmortems (
    incident_id uuid NOT NULL,
    body text NOT NULL,
    state text DEFAULT 'draft'::text NOT NULL,
    public_body text DEFAULT ''::text NOT NULL,
    author_id uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    completed_at timestamp with time zone,
    CONSTRAINT incident_postmortems_check CHECK (((state = 'completed'::text) = (completed_at IS NOT NULL))),
    CONSTRAINT incident_postmortems_state_check CHECK ((state = ANY (ARRAY['draft'::text, 'in_review'::text, 'completed'::text])))
);

CREATE TABLE incidents (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    check_id uuid,
    status text NOT NULL,
    title text NOT NULL,
    cause text,
    opened_at timestamp with time zone DEFAULT now() NOT NULL,
    acknowledged_at timestamp with time zone,
    acknowledged_by uuid,
    resolved_at timestamp with time zone,
    first_run_id uuid,
    last_run_id uuid,
    failing_locations uuid[] DEFAULT '{}'::uuid[] NOT NULL,
    manual boolean DEFAULT false NOT NULL,
    severity text DEFAULT 'major'::text NOT NULL,
    assignee_id uuid,
    project_id uuid NOT NULL,
    number integer NOT NULL,
    resolution text,
    parent_id uuid,
    CONSTRAINT incidents_resolution CHECK (((status = 'resolved'::text) = (resolution IS NOT NULL))),
    CONSTRAINT incidents_resolution_check CHECK ((resolution = ANY (ARRAY['fixed'::text, 'not_an_incident'::text]))),
    CONSTRAINT incidents_severity_check CHECK ((severity = ANY (ARRAY['critical'::text, 'major'::text, 'minor'::text]))),
    CONSTRAINT incidents_source CHECK ((manual OR ((check_id IS NOT NULL) AND (first_run_id IS NOT NULL)))),
    CONSTRAINT incidents_status_check CHECK ((status = ANY (ARRAY['open'::text, 'acknowledged'::text, 'resolved'::text])))
);

CREATE TABLE maintenance_announcement_components (
    announcement_id uuid NOT NULL,
    component_id uuid NOT NULL
);

CREATE TABLE maintenance_announcements (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    window_id uuid,
    page_id uuid NOT NULL,
    title text NOT NULL,
    message text NOT NULL,
    notify boolean DEFAULT true NOT NULL,
    created_by uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT maintenance_announcements_message_check CHECK (((length(message) >= 1) AND (length(message) <= 5000))),
    CONSTRAINT maintenance_announcements_title_check CHECK (((length(title) >= 1) AND (length(title) <= 200)))
);

CREATE TABLE maintenance_window_checks (
    window_id uuid NOT NULL,
    check_id uuid NOT NULL,
    project_id uuid NOT NULL
);

CREATE TABLE maintenance_windows (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    name text NOT NULL,
    starts_at timestamp with time zone NOT NULL,
    ends_at timestamp with time zone NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    tags text[] DEFAULT '{}'::text[] NOT NULL,
    recurrence text DEFAULT 'none'::text NOT NULL,
    timezone text DEFAULT 'UTC'::text NOT NULL,
    project_id uuid,
    every_check boolean DEFAULT false NOT NULL,
    key text,
    CONSTRAINT maintenance_windows_check CHECK ((ends_at > starts_at)),
    CONSTRAINT maintenance_windows_key_check CHECK ((key ~ '^[a-z0-9][a-z0-9_-]{0,62}$'::text)),
    CONSTRAINT maintenance_windows_key_in_project CHECK (((key IS NULL) OR (project_id IS NOT NULL))),
    CONSTRAINT maintenance_windows_recurrence_check CHECK ((recurrence = ANY (ARRAY['none'::text, 'daily'::text, 'weekly'::text])))
);

CREATE TABLE notification_attempts (
    notification_id uuid NOT NULL,
    attempt smallint NOT NULL,
    attempted_at timestamp with time zone DEFAULT now() NOT NULL,
    response_status smallint,
    latency_ms integer,
    response_excerpt text,
    error text
);

CREATE TABLE notification_rules (
    user_id uuid NOT NULL,
    urgency text NOT NULL,
    method text NOT NULL,
    after_minutes integer NOT NULL,
    CONSTRAINT notification_rules_after_minutes_check CHECK (((after_minutes >= 0) AND (after_minutes <= 60))),
    CONSTRAINT notification_rules_method_check CHECK ((method = ANY (ARRAY['email'::text, 'push'::text, 'sms'::text, 'voice'::text]))),
    CONSTRAINT notification_rules_urgency_check CHECK ((urgency = ANY (ARRAY['urgent'::text, 'not_urgent'::text])))
);

CREATE TABLE notifications (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    channel_id uuid,
    incident_id uuid,
    event text NOT NULL,
    payload jsonb NOT NULL,
    status text DEFAULT 'pending'::text NOT NULL,
    attempts smallint DEFAULT 0 NOT NULL,
    next_attempt_at timestamp with time zone DEFAULT now() NOT NULL,
    last_error text,
    sent_at timestamp with time zone,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    attempted_at timestamp with time zone,
    response_status smallint,
    latency_ms integer,
    response_excerpt text,
    replay_of uuid,
    request jsonb,
    user_id uuid,
    method text,
    kind text GENERATED ALWAYS AS (
CASE
    WHEN (event = 'test'::text) THEN 'test'::text
    WHEN (event = 'otlp.span'::text) THEN 'span'::text
    WHEN (incident_id IS NOT NULL) THEN 'incident'::text
    WHEN (event = ANY (ARRAY['suite.failed'::text, 'suite.recovered'::text])) THEN 'suite'::text
    WHEN (event = ANY (ARRAY['location.offline'::text, 'location.recovered'::text, 'runner.outdated'::text, 'tunnel.offline'::text, 'tunnel.recovered'::text, 'channel.failing'::text, 'schedule.left'::text])) THEN 'infrastructure'::text
    ELSE 'event'::text
END) STORED,
    CONSTRAINT notifications_method_check CHECK ((method = ANY (ARRAY['email'::text, 'push'::text, 'sms'::text, 'voice'::text]))),
    CONSTRAINT notifications_status_check CHECK ((status = ANY (ARRAY['pending'::text, 'sent'::text, 'failed'::text, 'not_sent'::text]))),
    CONSTRAINT notifications_target CHECK (((channel_id IS NOT NULL) OR (incident_id IS NOT NULL) OR (event = ANY (ARRAY['location.offline'::text, 'location.recovered'::text, 'runner.outdated'::text, 'otlp.span'::text, 'otlp.metrics'::text, 'tunnel.offline'::text, 'tunnel.recovered'::text, 'channel.failing'::text, 'schedule.left'::text, 'operator.heartbeat'::text, 'slo.burn_rate.firing'::text, 'slo.burn_rate.resolved'::text]))))
);

CREATE TABLE on_call_layer_members (
    layer_id uuid NOT NULL,
    "position" smallint NOT NULL,
    user_id uuid NOT NULL
);

CREATE TABLE on_call_layers (
    id uuid DEFAULT uuidv7() NOT NULL,
    schedule_id uuid NOT NULL,
    "position" smallint NOT NULL,
    name text NOT NULL,
    starts_at timestamp with time zone NOT NULL,
    shift_minutes integer NOT NULL,
    hours jsonb DEFAULT '[]'::jsonb NOT NULL,
    effective_from timestamp with time zone DEFAULT now() NOT NULL,
    effective_to timestamp with time zone,
    CONSTRAINT on_call_layers_check CHECK (((effective_to IS NULL) OR (effective_to >= effective_from))),
    CONSTRAINT on_call_layers_shift_minutes_check CHECK (((shift_minutes >= 60) AND (shift_minutes <= 40320)))
);

CREATE TABLE on_call_overrides (
    id uuid DEFAULT uuidv7() NOT NULL,
    schedule_id uuid NOT NULL,
    user_id uuid NOT NULL,
    starts_at timestamp with time zone NOT NULL,
    ends_at timestamp with time zone NOT NULL,
    created_by uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT on_call_overrides_check CHECK ((ends_at > starts_at))
);

CREATE TABLE on_call_schedules (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    name text NOT NULL,
    time_zone text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    deleted_at timestamp with time zone,
    deleted_by uuid
);

CREATE TABLE phone_numbers (
    user_id uuid NOT NULL,
    number text NOT NULL,
    verified_at timestamp with time zone,
    code_hash bytea,
    code_expires_at timestamp with time zone,
    code_attempts smallint DEFAULT 0 NOT NULL,
    opted_out_at timestamp with time zone,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT phone_numbers_number_check CHECK ((number ~ '^\+[1-9][0-9]{6,14}$'::text))
);

CREATE TABLE phone_pages (
    id uuid DEFAULT uuidv7() NOT NULL,
    notification_id uuid NOT NULL,
    org_id uuid NOT NULL,
    incident_id uuid NOT NULL,
    user_id uuid NOT NULL,
    kind text NOT NULL,
    number text NOT NULL,
    ack_code text NOT NULL,
    sid text,
    status text DEFAULT 'queued'::text NOT NULL,
    error_code text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT phone_pages_ack_code_check CHECK ((ack_code ~ '^[0-9]{4}$'::text)),
    CONSTRAINT phone_pages_kind_check CHECK ((kind = ANY (ARRAY['sms'::text, 'voice'::text])))
);

CREATE TABLE phone_usage (
    org_id uuid NOT NULL,
    month date NOT NULL,
    pages integer DEFAULT 0 NOT NULL
);

CREATE TABLE push_subscriptions (
    id uuid DEFAULT uuidv7() NOT NULL,
    user_id uuid NOT NULL,
    endpoint text NOT NULL,
    keys bytea NOT NULL,
    label text DEFAULT ''::text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    last_used_at timestamp with time zone
);

CREATE TABLE respond_tokens (
    token_hash bytea NOT NULL,
    incident_id uuid NOT NULL,
    user_id uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    expires_at timestamp with time zone NOT NULL
);

CREATE TABLE status_component_checks (
    component_id uuid NOT NULL,
    check_id uuid NOT NULL
);

CREATE TABLE status_component_phases (
    id uuid DEFAULT uuidv7() NOT NULL,
    component_id uuid NOT NULL,
    report_id uuid NOT NULL,
    impact text NOT NULL,
    started_at timestamp with time zone NOT NULL,
    ended_at timestamp with time zone,
    CONSTRAINT status_component_phases_check CHECK (((ended_at IS NULL) OR (ended_at >= started_at))),
    CONSTRAINT status_component_phases_impact_check CHECK ((impact = ANY (ARRAY['degraded'::text, 'partial_outage'::text, 'major_outage'::text, 'maintenance'::text])))
);

CREATE TABLE status_components (
    id uuid DEFAULT uuidv7() NOT NULL,
    page_id uuid NOT NULL,
    name text NOT NULL,
    description text DEFAULT ''::text NOT NULL,
    group_name text DEFAULT ''::text NOT NULL,
    "position" integer NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    automation text DEFAULT 'draft'::text NOT NULL,
    automation_impact text DEFAULT 'partial_outage'::text NOT NULL,
    cooldown_minutes integer DEFAULT 30 NOT NULL,
    first_message text DEFAULT ''::text NOT NULL,
    last_message text DEFAULT ''::text NOT NULL,
    automation_notify boolean DEFAULT true NOT NULL,
    CONSTRAINT status_components_automation_check CHECK ((automation = ANY (ARRAY['off'::text, 'draft'::text, 'publish'::text]))),
    CONSTRAINT status_components_automation_impact_check CHECK ((automation_impact = ANY (ARRAY['degraded'::text, 'partial_outage'::text, 'major_outage'::text]))),
    CONSTRAINT status_components_cooldown_minutes_check CHECK (((cooldown_minutes >= 0) AND (cooldown_minutes <= 1440))),
    CONSTRAINT status_components_name_check CHECK (((length(name) >= 1) AND (length(name) <= 100)))
);

CREATE TABLE status_deliveries (
    id uuid DEFAULT uuidv7() NOT NULL,
    subscriber_id uuid NOT NULL,
    kind text NOT NULL,
    update_id uuid,
    status text DEFAULT 'pending'::text NOT NULL,
    attempts smallint DEFAULT 0 NOT NULL,
    next_attempt_at timestamp with time zone DEFAULT now() NOT NULL,
    last_error text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    sent_at timestamp with time zone,
    report_id uuid,
    CONSTRAINT status_deliveries_check CHECK ((((kind = 'update'::text) = (update_id IS NOT NULL)) AND ((kind = 'postmortem'::text) = (report_id IS NOT NULL)))),
    CONSTRAINT status_deliveries_kind_check CHECK ((kind = ANY (ARRAY['confirm'::text, 'update'::text, 'postmortem'::text]))),
    CONSTRAINT status_deliveries_status_check CHECK ((status = ANY (ARRAY['pending'::text, 'sent'::text, 'failed'::text])))
);

CREATE TABLE status_pages (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    slug text NOT NULL,
    title text NOT NULL,
    description text DEFAULT ''::text NOT NULL,
    custom_domain text,
    published boolean DEFAULT false NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    email_subscriptions boolean DEFAULT true NOT NULL,
    webhook_subscriptions boolean DEFAULT true NOT NULL,
    feeds boolean DEFAULT true NOT NULL,
    domain_verified_at timestamp with time zone,
    logo bytea,
    logo_type text,
    logo_updated_at timestamp with time zone,
    accent text,
    timezone text DEFAULT 'UTC'::text NOT NULL,
    CONSTRAINT status_pages_accent_check CHECK ((accent ~ '^#[0-9a-f]{6}$'::text)),
    CONSTRAINT status_pages_domain_verified CHECK (((domain_verified_at IS NULL) OR (custom_domain IS NOT NULL))),
    CONSTRAINT status_pages_logo CHECK ((((logo IS NULL) = (logo_type IS NULL)) AND ((logo IS NULL) = (logo_updated_at IS NULL)))),
    CONSTRAINT status_pages_logo_check CHECK ((octet_length(logo) <= 524288)),
    CONSTRAINT status_pages_logo_type_check CHECK ((logo_type = ANY (ARRAY['image/png'::text, 'image/jpeg'::text, 'image/webp'::text, 'image/svg+xml'::text]))),
    CONSTRAINT status_pages_slug_check CHECK ((slug ~ '^[a-z0-9][a-z0-9-]{1,62}$'::text))
);

CREATE TABLE status_report_components (
    report_id uuid NOT NULL,
    component_id uuid NOT NULL,
    impact text NOT NULL,
    CONSTRAINT status_report_components_impact_check CHECK ((impact = ANY (ARRAY['degraded'::text, 'partial_outage'::text, 'major_outage'::text, 'maintenance'::text])))
);

CREATE TABLE status_report_incidents (
    report_id uuid NOT NULL,
    incident_id uuid NOT NULL
);

CREATE TABLE status_report_updates (
    id uuid DEFAULT uuidv7() NOT NULL,
    report_id uuid NOT NULL,
    state text NOT NULL,
    message text NOT NULL,
    impacts jsonb DEFAULT '[]'::jsonb NOT NULL,
    author_id uuid,
    notify boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    edited_at timestamp with time zone
);

CREATE TABLE status_reports (
    id uuid DEFAULT uuidv7() NOT NULL,
    page_id uuid NOT NULL,
    kind text NOT NULL,
    title text NOT NULL,
    state text NOT NULL,
    draft boolean DEFAULT false NOT NULL,
    automatic boolean DEFAULT false NOT NULL,
    starts_at timestamp with time zone,
    ends_at timestamp with time zone,
    created_by uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    published_at timestamp with time zone,
    resolved_at timestamp with time zone,
    postmortem text DEFAULT ''::text NOT NULL,
    postmortem_at timestamp with time zone,
    announcement_id uuid,
    CONSTRAINT status_reports_check CHECK (((kind = 'incident'::text) = (state = ANY (ARRAY['investigating'::text, 'identified'::text, 'monitoring'::text, 'resolved'::text])))),
    CONSTRAINT status_reports_check1 CHECK ((draft = (published_at IS NULL))),
    CONSTRAINT status_reports_kind_check CHECK ((kind = ANY (ARRAY['incident'::text, 'maintenance'::text]))),
    CONSTRAINT status_reports_state_check CHECK ((state = ANY (ARRAY['investigating'::text, 'identified'::text, 'monitoring'::text, 'resolved'::text, 'scheduled'::text, 'in_progress'::text, 'completed'::text]))),
    CONSTRAINT status_reports_title_check CHECK (((length(title) >= 1) AND (length(title) <= 200)))
);

CREATE TABLE status_subscriber_components (
    subscriber_id uuid NOT NULL,
    component_id uuid NOT NULL
);

CREATE TABLE status_subscribers (
    id uuid DEFAULT uuidv7() NOT NULL,
    page_id uuid NOT NULL,
    kind text NOT NULL,
    email text,
    webhook_url bytea,
    webhook_label text,
    webhook_secret bytea,
    all_components boolean DEFAULT true NOT NULL,
    token_hash bytea NOT NULL,
    token_sealed bytea NOT NULL,
    confirmed_at timestamp with time zone,
    failures integer DEFAULT 0 NOT NULL,
    disabled_at timestamp with time zone,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT status_subscribers_check CHECK (((kind = 'email'::text) = (email IS NOT NULL))),
    CONSTRAINT status_subscribers_check1 CHECK (((kind = 'webhook'::text) = ((webhook_url IS NOT NULL) AND (webhook_secret IS NOT NULL)))),
    CONSTRAINT status_subscribers_kind_check CHECK ((kind = ANY (ARRAY['email'::text, 'webhook'::text])))
);

CREATE TABLE web_push_keys (
    id uuid DEFAULT uuidv7() NOT NULL,
    private_key bytea NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);

-- Constraints

ALTER TABLE ONLY alert_channels
    ADD CONSTRAINT alert_channels_org_id_id_key UNIQUE (org_id, id);

ALTER TABLE ONLY alert_channels
    ADD CONSTRAINT alert_channels_pkey PRIMARY KEY (id);

ALTER TABLE ONLY alert_routes
    ADD CONSTRAINT alert_routes_pkey PRIMARY KEY (id);

ALTER TABLE ONLY calendar_tokens
    ADD CONSTRAINT calendar_tokens_pkey PRIMARY KEY (user_id);

ALTER TABLE ONLY calendar_tokens
    ADD CONSTRAINT calendar_tokens_token_hash_key UNIQUE (token_hash);

ALTER TABLE ONLY escalation_policies
    ADD CONSTRAINT escalation_policies_org_id_id_key UNIQUE (org_id, id);

ALTER TABLE ONLY escalation_policies
    ADD CONSTRAINT escalation_policies_pkey PRIMARY KEY (id);

ALTER TABLE ONLY escalation_recipients
    ADD CONSTRAINT escalation_recipients_pkey PRIMARY KEY (id);

ALTER TABLE ONLY escalation_recipients
    ADD CONSTRAINT escalation_recipients_unique UNIQUE NULLS NOT DISTINCT (run_id, channel_id, user_id, admins);

ALTER TABLE ONLY escalation_runs
    ADD CONSTRAINT escalation_runs_pkey PRIMARY KEY (id);

ALTER TABLE ONLY escalation_steps
    ADD CONSTRAINT escalation_steps_pkey PRIMARY KEY (policy_id, "position");

ALTER TABLE ONLY escalation_targets
    ADD CONSTRAINT escalation_targets_pkey PRIMARY KEY (policy_id, "position", ordinal);

ALTER TABLE ONLY incident_events
    ADD CONSTRAINT incident_events_pkey PRIMARY KEY (id);

ALTER TABLE ONLY incident_follow_ups
    ADD CONSTRAINT incident_follow_ups_pkey PRIMARY KEY (id);

ALTER TABLE ONLY incident_links
    ADD CONSTRAINT incident_links_pkey PRIMARY KEY (incident_id, channel_id);

ALTER TABLE ONLY incident_postmortems
    ADD CONSTRAINT incident_postmortems_pkey PRIMARY KEY (incident_id);

ALTER TABLE ONLY incidents
    ADD CONSTRAINT incidents_number UNIQUE (org_id, number);

ALTER TABLE ONLY incidents
    ADD CONSTRAINT incidents_pkey PRIMARY KEY (id);

ALTER TABLE ONLY maintenance_announcement_components
    ADD CONSTRAINT maintenance_announcement_components_pkey PRIMARY KEY (announcement_id, component_id);

ALTER TABLE ONLY maintenance_announcements
    ADD CONSTRAINT maintenance_announcements_pkey PRIMARY KEY (id);

ALTER TABLE ONLY maintenance_announcements
    ADD CONSTRAINT maintenance_announcements_window_id_page_id_key UNIQUE (window_id, page_id);

ALTER TABLE ONLY maintenance_window_checks
    ADD CONSTRAINT maintenance_window_checks_pkey PRIMARY KEY (window_id, check_id);

ALTER TABLE ONLY maintenance_windows
    ADD CONSTRAINT maintenance_windows_pkey PRIMARY KEY (id);

ALTER TABLE ONLY notification_attempts
    ADD CONSTRAINT notification_attempts_pkey PRIMARY KEY (notification_id, attempt);

ALTER TABLE ONLY notification_rules
    ADD CONSTRAINT notification_rules_pkey PRIMARY KEY (user_id, urgency, method);

ALTER TABLE ONLY notifications
    ADD CONSTRAINT notifications_pkey PRIMARY KEY (id);

ALTER TABLE ONLY on_call_layer_members
    ADD CONSTRAINT on_call_layer_members_pkey PRIMARY KEY (layer_id, "position");

ALTER TABLE ONLY on_call_layers
    ADD CONSTRAINT on_call_layers_pkey PRIMARY KEY (id);

ALTER TABLE ONLY on_call_overrides
    ADD CONSTRAINT on_call_overrides_pkey PRIMARY KEY (id);

ALTER TABLE ONLY on_call_schedules
    ADD CONSTRAINT on_call_schedules_org_id_id_key UNIQUE (org_id, id);

ALTER TABLE ONLY on_call_schedules
    ADD CONSTRAINT on_call_schedules_pkey PRIMARY KEY (id);

ALTER TABLE ONLY phone_numbers
    ADD CONSTRAINT phone_numbers_pkey PRIMARY KEY (user_id);

ALTER TABLE ONLY phone_pages
    ADD CONSTRAINT phone_pages_notification_id_key UNIQUE (notification_id);

ALTER TABLE ONLY phone_pages
    ADD CONSTRAINT phone_pages_pkey PRIMARY KEY (id);

ALTER TABLE ONLY phone_pages
    ADD CONSTRAINT phone_pages_sid_key UNIQUE (sid);

ALTER TABLE ONLY phone_usage
    ADD CONSTRAINT phone_usage_pkey PRIMARY KEY (org_id, month);

ALTER TABLE ONLY push_subscriptions
    ADD CONSTRAINT push_subscriptions_endpoint_key UNIQUE (endpoint);

ALTER TABLE ONLY push_subscriptions
    ADD CONSTRAINT push_subscriptions_pkey PRIMARY KEY (id);

ALTER TABLE ONLY respond_tokens
    ADD CONSTRAINT respond_tokens_pkey PRIMARY KEY (token_hash);

ALTER TABLE ONLY status_component_checks
    ADD CONSTRAINT status_component_checks_pkey PRIMARY KEY (component_id, check_id);

ALTER TABLE ONLY status_component_phases
    ADD CONSTRAINT status_component_phases_pkey PRIMARY KEY (id);

ALTER TABLE ONLY status_components
    ADD CONSTRAINT status_components_pkey PRIMARY KEY (id);

ALTER TABLE ONLY status_deliveries
    ADD CONSTRAINT status_deliveries_pkey PRIMARY KEY (id);

ALTER TABLE ONLY status_pages
    ADD CONSTRAINT status_pages_custom_domain_key UNIQUE (custom_domain);

ALTER TABLE ONLY status_pages
    ADD CONSTRAINT status_pages_pkey PRIMARY KEY (id);

ALTER TABLE ONLY status_pages
    ADD CONSTRAINT status_pages_slug_key UNIQUE (slug);

ALTER TABLE ONLY status_report_components
    ADD CONSTRAINT status_report_components_pkey PRIMARY KEY (report_id, component_id);

ALTER TABLE ONLY status_report_incidents
    ADD CONSTRAINT status_report_incidents_pkey PRIMARY KEY (report_id, incident_id);

ALTER TABLE ONLY status_report_updates
    ADD CONSTRAINT status_report_updates_pkey PRIMARY KEY (id);

ALTER TABLE ONLY status_reports
    ADD CONSTRAINT status_reports_pkey PRIMARY KEY (id);

ALTER TABLE ONLY status_subscriber_components
    ADD CONSTRAINT status_subscriber_components_pkey PRIMARY KEY (subscriber_id, component_id);

ALTER TABLE ONLY status_subscribers
    ADD CONSTRAINT status_subscribers_pkey PRIMARY KEY (id);

ALTER TABLE ONLY status_subscribers
    ADD CONSTRAINT status_subscribers_token_hash_key UNIQUE (token_hash);

ALTER TABLE ONLY web_push_keys
    ADD CONSTRAINT web_push_keys_pkey PRIMARY KEY (id);

-- Functions

CREATE FUNCTION alert_routes_fallback() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  INSERT INTO alert_routes (org_id, fallback, events) VALUES (NEW.id, true, '{opened,acknowledged,resolved}');
  RETURN NEW;
END
$$;

CREATE FUNCTION incident_agent_location(i incidents) RETURNS uuid
    LANGUAGE sql STABLE
    AS $$
  SELECT coalesce(i.failing_locations[1],
                  (SELECT l.location_id FROM check_locations l WHERE l.check_id = i.check_id
                   ORDER BY l.location_id LIMIT 1))
$$;

CREATE FUNCTION incidents_number() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  UPDATE organizations SET incident_count = incident_count + 1 WHERE id = NEW.org_id
  RETURNING incident_count INTO NEW.number;
  RETURN NEW;
END
$$;

CREATE FUNCTION layer_hours(l on_call_layers, tz text, since timestamp with time zone, until timestamp with time zone) RETURNS TABLE(start timestamp with time zone, finish timestamp with time zone)
    LANGUAGE sql STABLE
    AS $$
  SELECT (d::date + (h->>'from')::time) AT TIME ZONE tz,
         (d::date + (h->>'to')::time
            + CASE WHEN (h->>'to')::time <= (h->>'from')::time THEN interval '1 day' ELSE interval '0' END) AT TIME ZONE tz
  FROM generate_series((since AT TIME ZONE tz)::date - 1, (until AT TIME ZONE tz)::date, interval '1 day') AS d,
       jsonb_array_elements(l.hours) AS h
  WHERE extract(isodow FROM d)::int - 1 = (h->>'day')::int
$$;

CREATE FUNCTION maintenance_active(w maintenance_windows, instant timestamp with time zone) RETURNS boolean
    LANGUAGE sql STABLE
    AS $$
  WITH local AS (
    SELECT instant AT TIME ZONE w.timezone AS now_local,
           w.starts_at AT TIME ZONE w.timezone AS first_local,
           CASE w.recurrence WHEN 'weekly' THEN 'week' ELSE 'day' END AS unit,
           CASE w.recurrence WHEN 'weekly' THEN interval '7 days' ELSE interval '1 day' END AS period
  ), candidate AS (
    SELECT date_trunc(unit, now_local) + (first_local - date_trunc(unit, first_local)) AS start_local, now_local, period
    FROM local
  ), latest AS (
    SELECT (CASE WHEN start_local > now_local THEN start_local - period ELSE start_local END) AT TIME ZONE w.timezone
           AS starts_at
    FROM candidate
  )
  SELECT CASE
    WHEN instant < w.starts_at THEN false
    WHEN w.recurrence = 'none' THEN instant < w.ends_at
    ELSE instant < (SELECT starts_at FROM latest)
                   + make_interval(secs => extract(epoch FROM w.ends_at - w.starts_at)::double precision)
  END
$$;

CREATE FUNCTION maintenance_check_ids(w maintenance_windows) RETURNS uuid[]
    LANGUAGE sql STABLE
    AS $$
  SELECT coalesce(array_agg(m.check_id ORDER BY m.check_id), '{}') FROM maintenance_window_checks m
  WHERE m.window_id = w.id
$$;

CREATE FUNCTION maintenance_covers(w maintenance_windows, in_project uuid, in_check uuid, in_tags text[]) RETURNS boolean
    LANGUAGE sql STABLE
    AS $$
  SELECT (w.project_id IS NULL OR w.project_id = in_project)
     AND (w.every_check
          OR coalesce(w.tags && in_tags, false)
          OR EXISTS (SELECT 1 FROM maintenance_window_checks m WHERE m.window_id = w.id AND m.check_id = in_check))
$$;

CREATE FUNCTION maintenance_occurrence(w maintenance_windows, instant timestamp with time zone) RETURNS TABLE(starts_at timestamp with time zone, ends_at timestamp with time zone)
    LANGUAGE sql STABLE
    AS $$
  WITH span AS (
    SELECT make_interval(secs => extract(epoch FROM w.ends_at - w.starts_at)::double precision) AS length
  ), local AS (
    SELECT instant AT TIME ZONE w.timezone AS now_local,
           w.starts_at AT TIME ZONE w.timezone AS first_local,
           CASE w.recurrence WHEN 'weekly' THEN 'week' ELSE 'day' END AS unit,
           CASE w.recurrence WHEN 'weekly' THEN interval '7 days' ELSE interval '1 day' END AS period
  ), candidate AS (
    SELECT date_trunc(unit, now_local) + (first_local - date_trunc(unit, first_local)) AS start_local,
           now_local, period
    FROM local
  ), latest AS (
    SELECT CASE WHEN start_local > now_local THEN start_local - period ELSE start_local END AS start_local, period
    FROM candidate
  ), chosen AS (
    SELECT CASE
      WHEN w.recurrence = 'none' OR instant < w.starts_at THEN w.starts_at
      WHEN (latest.start_local AT TIME ZONE w.timezone) + span.length > instant
        THEN latest.start_local AT TIME ZONE w.timezone
      ELSE (latest.start_local + latest.period) AT TIME ZONE w.timezone
    END AS starts_at
    FROM latest, span
  )
  SELECT chosen.starts_at, chosen.starts_at + span.length FROM chosen, span
$$;

CREATE FUNCTION notification_urgency(event text) RETURNS smallint
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$
  SELECT CASE
    WHEN event IN ('opened', 'escalated', 'reminder', 'test', 'location.offline', 'tunnel.offline',
                   'suite.failed', 'channel.failing', 'schedule.left', 'runner.outdated') THEN 0
    WHEN event IN ('acknowledged', 'operator.heartbeat') THEN 1
    WHEN event = 'resolved' OR event LIKE '%.recovered' THEN 2
    ELSE 3
  END::smallint
$$;

CREATE FUNCTION schedules_member_left() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  INSERT INTO notifications (org_id, event, payload)
  SELECT DISTINCT s.org_id, 'schedule.left', jsonb_build_object(
    'subject', jsonb_build_object('kind', 'schedule', 'id', s.id, 'name', s.name),
    'title', s.name || ' lost ' || (SELECT name FROM users WHERE id = OLD.user_id) || ', who left the organization',
    'severity', 'major',
    'dedupKey', 'schedule:' || s.id || ':' || OLD.user_id)
  FROM on_call_schedules s
  JOIN on_call_layers l ON l.schedule_id = s.id AND l.effective_to IS NULL
  JOIN on_call_layer_members m ON m.layer_id = l.id AND m.user_id = OLD.user_id
  WHERE s.org_id = OLD.org_id AND s.deleted_at IS NULL;
  DELETE FROM on_call_layer_members m USING on_call_layers l, on_call_schedules s
  WHERE m.layer_id = l.id AND l.schedule_id = s.id AND s.org_id = OLD.org_id AND m.user_id = OLD.user_id;
  DELETE FROM on_call_overrides o USING on_call_schedules s
  WHERE o.schedule_id = s.id AND s.org_id = OLD.org_id AND o.user_id = OLD.user_id;
  DELETE FROM escalation_targets WHERE org_id = OLD.org_id AND user_id = OLD.user_id;
  RETURN OLD;
END
$$;

-- Indexes

CREATE INDEX alert_channels_events ON alert_channels USING gin (events) WHERE enabled;

CREATE UNIQUE INDEX alert_channels_name ON alert_channels USING btree (org_id, lower(name)) WHERE (deleted_at IS NULL);

CREATE INDEX alert_channels_org ON alert_channels USING btree (org_id);

CREATE UNIQUE INDEX alert_routes_fallback_one ON alert_routes USING btree (org_id) WHERE fallback;

CREATE UNIQUE INDEX alert_routes_key ON alert_routes USING btree (project_id, key) WHERE (key IS NOT NULL);

CREATE INDEX alert_routes_org ON alert_routes USING btree (org_id);

CREATE INDEX alert_routes_project ON alert_routes USING btree (project_id) WHERE (project_id IS NOT NULL);

CREATE UNIQUE INDEX escalation_policies_name ON escalation_policies USING btree (org_id, lower(name));

CREATE INDEX escalation_policies_org ON escalation_policies USING btree (org_id);

CREATE INDEX escalation_recipients_channel ON escalation_recipients USING btree (channel_id) WHERE (channel_id IS NOT NULL);

CREATE INDEX escalation_runs_due ON escalation_runs USING btree (due_at) WHERE (due_at IS NOT NULL);

CREATE INDEX escalation_runs_incident ON escalation_runs USING btree (incident_id);

CREATE INDEX escalation_targets_channel ON escalation_targets USING btree (channel_id) WHERE (channel_id IS NOT NULL);

CREATE INDEX escalation_targets_schedule ON escalation_targets USING btree (schedule_id) WHERE (schedule_id IS NOT NULL);

CREATE INDEX incident_events_incident ON incident_events USING btree (incident_id, id);

CREATE INDEX incident_follow_ups_incident ON incident_follow_ups USING btree (incident_id, id);

CREATE INDEX incident_follow_ups_open ON incident_follow_ups USING btree (due_on) WHERE (state = 'open'::text);

CREATE UNIQUE INDEX incidents_one_open ON incidents USING btree (check_id) WHERE (status <> 'resolved'::text);

CREATE INDEX incidents_org ON incidents USING btree (org_id, id DESC);

CREATE INDEX incidents_parent ON incidents USING btree (parent_id) WHERE (parent_id IS NOT NULL);

CREATE INDEX incidents_project ON incidents USING btree (project_id, opened_at DESC);

CREATE INDEX maintenance_announcements_page ON maintenance_announcements USING btree (page_id);

CREATE INDEX maintenance_org ON maintenance_windows USING btree (org_id, ends_at);

CREATE INDEX maintenance_project ON maintenance_windows USING btree (project_id, ends_at) WHERE (project_id IS NOT NULL);

CREATE INDEX maintenance_window_checks_check ON maintenance_window_checks USING btree (check_id);

CREATE UNIQUE INDEX maintenance_windows_in_project ON maintenance_windows USING btree (id, project_id);

CREATE UNIQUE INDEX maintenance_windows_key ON maintenance_windows USING btree (project_id, key) WHERE (key IS NOT NULL);

CREATE INDEX notifications_channel ON notifications USING btree (channel_id, id DESC);

CREATE INDEX notifications_due ON notifications USING btree (org_id, notification_urgency(event), next_attempt_at) WHERE (status = 'pending'::text);

CREATE INDEX notifications_incident ON notifications USING btree (incident_id, id) WHERE (incident_id IS NOT NULL);

CREATE INDEX notifications_kind ON notifications USING btree (org_id, kind, id DESC);

CREATE INDEX notifications_org ON notifications USING btree (org_id, id DESC);

CREATE INDEX notifications_pending ON notifications USING btree (next_attempt_at) WHERE (status = 'pending'::text);

CREATE INDEX notifications_pending_incident ON notifications USING btree (channel_id, incident_id, id) WHERE (status = 'pending'::text);

CREATE INDEX on_call_layer_members_user ON on_call_layer_members USING btree (user_id);

CREATE INDEX on_call_layers_schedule ON on_call_layers USING btree (schedule_id, "position");

CREATE INDEX on_call_overrides_schedule ON on_call_overrides USING btree (schedule_id, ends_at);

CREATE UNIQUE INDEX phone_numbers_verified ON phone_numbers USING btree (number) WHERE (verified_at IS NOT NULL);

CREATE INDEX phone_pages_person ON phone_pages USING btree (user_id, created_at DESC);

CREATE INDEX push_subscriptions_user ON push_subscriptions USING btree (user_id);

CREATE INDEX respond_tokens_expires ON respond_tokens USING btree (expires_at);

CREATE INDEX respond_tokens_incident ON respond_tokens USING btree (incident_id);

CREATE UNIQUE INDEX schedules_name ON on_call_schedules USING btree (org_id, lower(name)) WHERE (deleted_at IS NULL);

CREATE INDEX status_component_checks_check ON status_component_checks USING btree (check_id);

CREATE INDEX status_component_phases_component ON status_component_phases USING btree (component_id, started_at);

CREATE UNIQUE INDEX status_component_phases_open ON status_component_phases USING btree (component_id, report_id) WHERE (ended_at IS NULL);

CREATE INDEX status_components_page ON status_components USING btree (page_id, "position");

CREATE INDEX status_deliveries_due ON status_deliveries USING btree (next_attempt_at) WHERE (status = 'pending'::text);

CREATE INDEX status_deliveries_update ON status_deliveries USING btree (update_id);

CREATE INDEX status_report_components_component ON status_report_components USING btree (component_id);

CREATE INDEX status_report_incidents_incident ON status_report_incidents USING btree (incident_id);

CREATE INDEX status_report_updates_report ON status_report_updates USING btree (report_id, id);

CREATE UNIQUE INDEX status_reports_occurrence ON status_reports USING btree (announcement_id, starts_at) WHERE (announcement_id IS NOT NULL);

CREATE INDEX status_reports_open ON status_reports USING btree (page_id) WHERE (resolved_at IS NULL);

CREATE INDEX status_reports_page ON status_reports USING btree (page_id, id DESC);

CREATE UNIQUE INDEX status_subscribers_email ON status_subscribers USING btree (page_id, lower(email)) WHERE (kind = 'email'::text);

CREATE INDEX status_subscribers_page ON status_subscribers USING btree (page_id, id DESC);

-- Foreign Keys

ALTER TABLE ONLY agent_runs
    ADD CONSTRAINT agent_runs_incident_id_fkey FOREIGN KEY (incident_id) REFERENCES incidents(id) ON DELETE CASCADE;

ALTER TABLE ONLY alert_channels
    ADD CONSTRAINT alert_channels_deleted_by_fkey FOREIGN KEY (deleted_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY alert_channels
    ADD CONSTRAINT alert_channels_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY alert_routes
    ADD CONSTRAINT alert_routes_channel_fkey FOREIGN KEY (org_id, channel_id) REFERENCES alert_channels(org_id, id);

ALTER TABLE ONLY alert_routes
    ADD CONSTRAINT alert_routes_check_fkey FOREIGN KEY (project_id, check_id) REFERENCES checks(project_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY alert_routes
    ADD CONSTRAINT alert_routes_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY alert_routes
    ADD CONSTRAINT alert_routes_policy_fkey FOREIGN KEY (org_id, policy_id) REFERENCES escalation_policies(org_id, id);

ALTER TABLE ONLY alert_routes
    ADD CONSTRAINT alert_routes_project_fkey FOREIGN KEY (org_id, project_id) REFERENCES projects(org_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY calendar_tokens
    ADD CONSTRAINT calendar_tokens_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY escalation_policies
    ADD CONSTRAINT escalation_policies_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY escalation_recipients
    ADD CONSTRAINT escalation_recipients_channel_id_fkey FOREIGN KEY (channel_id) REFERENCES alert_channels(id);

ALTER TABLE ONLY escalation_recipients
    ADD CONSTRAINT escalation_recipients_run_id_fkey FOREIGN KEY (run_id) REFERENCES escalation_runs(id) ON DELETE CASCADE;

ALTER TABLE ONLY escalation_recipients
    ADD CONSTRAINT escalation_recipients_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY escalation_runs
    ADD CONSTRAINT escalation_runs_incident_id_fkey FOREIGN KEY (incident_id) REFERENCES incidents(id) ON DELETE CASCADE;

ALTER TABLE ONLY escalation_runs
    ADD CONSTRAINT escalation_runs_route_id_fkey FOREIGN KEY (route_id) REFERENCES alert_routes(id) ON DELETE SET NULL;

ALTER TABLE ONLY escalation_runs
    ADD CONSTRAINT escalation_runs_stopped_for_fkey FOREIGN KEY (stopped_for) REFERENCES incidents(id) ON DELETE SET NULL;

ALTER TABLE ONLY escalation_steps
    ADD CONSTRAINT escalation_steps_policy_id_fkey FOREIGN KEY (policy_id) REFERENCES escalation_policies(id) ON DELETE CASCADE;

ALTER TABLE ONLY escalation_targets
    ADD CONSTRAINT escalation_targets_org_id_channel_id_fkey FOREIGN KEY (org_id, channel_id) REFERENCES alert_channels(org_id, id);

ALTER TABLE ONLY escalation_targets
    ADD CONSTRAINT escalation_targets_org_id_policy_id_fkey FOREIGN KEY (org_id, policy_id) REFERENCES escalation_policies(org_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY escalation_targets
    ADD CONSTRAINT escalation_targets_policy_id_position_fkey FOREIGN KEY (policy_id, "position") REFERENCES escalation_steps(policy_id, "position") ON DELETE CASCADE;

ALTER TABLE ONLY escalation_targets
    ADD CONSTRAINT escalation_targets_schedule_fkey FOREIGN KEY (org_id, schedule_id) REFERENCES on_call_schedules(org_id, id);

ALTER TABLE ONLY escalation_targets
    ADD CONSTRAINT escalation_targets_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY incident_events
    ADD CONSTRAINT incident_events_author_id_fkey FOREIGN KEY (author_id) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY incident_events
    ADD CONSTRAINT incident_events_incident_id_fkey FOREIGN KEY (incident_id) REFERENCES incidents(id) ON DELETE CASCADE;

ALTER TABLE ONLY incident_follow_ups
    ADD CONSTRAINT incident_follow_ups_incident_id_fkey FOREIGN KEY (incident_id) REFERENCES incidents(id) ON DELETE CASCADE;

ALTER TABLE ONLY incident_follow_ups
    ADD CONSTRAINT incident_follow_ups_owner_id_fkey FOREIGN KEY (owner_id) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY incident_links
    ADD CONSTRAINT incident_links_channel_id_fkey FOREIGN KEY (channel_id) REFERENCES alert_channels(id) ON DELETE CASCADE;

ALTER TABLE ONLY incident_links
    ADD CONSTRAINT incident_links_incident_id_fkey FOREIGN KEY (incident_id) REFERENCES incidents(id) ON DELETE CASCADE;

ALTER TABLE ONLY incident_postmortems
    ADD CONSTRAINT incident_postmortems_author_id_fkey FOREIGN KEY (author_id) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY incident_postmortems
    ADD CONSTRAINT incident_postmortems_incident_id_fkey FOREIGN KEY (incident_id) REFERENCES incidents(id) ON DELETE CASCADE;

ALTER TABLE ONLY incidents
    ADD CONSTRAINT incidents_acknowledged_by_fkey FOREIGN KEY (acknowledged_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY incidents
    ADD CONSTRAINT incidents_assignee_id_fkey FOREIGN KEY (assignee_id) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY incidents
    ADD CONSTRAINT incidents_check_id_fkey FOREIGN KEY (check_id) REFERENCES checks(id) ON DELETE CASCADE;

ALTER TABLE ONLY incidents
    ADD CONSTRAINT incidents_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY incidents
    ADD CONSTRAINT incidents_parent_id_fkey FOREIGN KEY (parent_id) REFERENCES incidents(id) ON DELETE SET NULL;

ALTER TABLE ONLY incidents
    ADD CONSTRAINT incidents_project_fkey FOREIGN KEY (org_id, project_id) REFERENCES projects(org_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY maintenance_announcement_components
    ADD CONSTRAINT maintenance_announcement_components_announcement_id_fkey FOREIGN KEY (announcement_id) REFERENCES maintenance_announcements(id) ON DELETE CASCADE;

ALTER TABLE ONLY maintenance_announcement_components
    ADD CONSTRAINT maintenance_announcement_components_component_id_fkey FOREIGN KEY (component_id) REFERENCES status_components(id) ON DELETE CASCADE;

ALTER TABLE ONLY maintenance_announcements
    ADD CONSTRAINT maintenance_announcements_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY maintenance_announcements
    ADD CONSTRAINT maintenance_announcements_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY maintenance_announcements
    ADD CONSTRAINT maintenance_announcements_page_id_fkey FOREIGN KEY (page_id) REFERENCES status_pages(id) ON DELETE CASCADE;

ALTER TABLE ONLY maintenance_announcements
    ADD CONSTRAINT maintenance_announcements_window_id_fkey FOREIGN KEY (window_id) REFERENCES maintenance_windows(id) ON DELETE SET NULL;

ALTER TABLE ONLY maintenance_window_checks
    ADD CONSTRAINT maintenance_window_checks_check_fkey FOREIGN KEY (project_id, check_id) REFERENCES checks(project_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY maintenance_window_checks
    ADD CONSTRAINT maintenance_window_checks_window_fkey FOREIGN KEY (window_id, project_id) REFERENCES maintenance_windows(id, project_id) ON DELETE CASCADE;

ALTER TABLE ONLY maintenance_windows
    ADD CONSTRAINT maintenance_windows_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY maintenance_windows
    ADD CONSTRAINT maintenance_windows_project_fkey FOREIGN KEY (org_id, project_id) REFERENCES projects(org_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY notification_attempts
    ADD CONSTRAINT notification_attempts_notification_id_fkey FOREIGN KEY (notification_id) REFERENCES notifications(id) ON DELETE CASCADE;

ALTER TABLE ONLY notification_rules
    ADD CONSTRAINT notification_rules_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY notifications
    ADD CONSTRAINT notifications_channel_id_fkey FOREIGN KEY (channel_id) REFERENCES alert_channels(id) ON DELETE CASCADE;

ALTER TABLE ONLY notifications
    ADD CONSTRAINT notifications_incident_id_fkey FOREIGN KEY (incident_id) REFERENCES incidents(id) ON DELETE CASCADE;

ALTER TABLE ONLY notifications
    ADD CONSTRAINT notifications_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY notifications
    ADD CONSTRAINT notifications_replay_of_fkey FOREIGN KEY (replay_of) REFERENCES notifications(id) ON DELETE SET NULL;

ALTER TABLE ONLY notifications
    ADD CONSTRAINT notifications_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY on_call_layer_members
    ADD CONSTRAINT on_call_layer_members_layer_id_fkey FOREIGN KEY (layer_id) REFERENCES on_call_layers(id) ON DELETE CASCADE;

ALTER TABLE ONLY on_call_layer_members
    ADD CONSTRAINT on_call_layer_members_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY on_call_layers
    ADD CONSTRAINT on_call_layers_schedule_id_fkey FOREIGN KEY (schedule_id) REFERENCES on_call_schedules(id) ON DELETE CASCADE;

ALTER TABLE ONLY on_call_overrides
    ADD CONSTRAINT on_call_overrides_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY on_call_overrides
    ADD CONSTRAINT on_call_overrides_schedule_id_fkey FOREIGN KEY (schedule_id) REFERENCES on_call_schedules(id) ON DELETE CASCADE;

ALTER TABLE ONLY on_call_overrides
    ADD CONSTRAINT on_call_overrides_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY on_call_schedules
    ADD CONSTRAINT on_call_schedules_deleted_by_fkey FOREIGN KEY (deleted_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY on_call_schedules
    ADD CONSTRAINT on_call_schedules_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY phone_numbers
    ADD CONSTRAINT phone_numbers_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY phone_pages
    ADD CONSTRAINT phone_pages_incident_id_fkey FOREIGN KEY (incident_id) REFERENCES incidents(id) ON DELETE CASCADE;

ALTER TABLE ONLY phone_pages
    ADD CONSTRAINT phone_pages_notification_id_fkey FOREIGN KEY (notification_id) REFERENCES notifications(id) ON DELETE CASCADE;

ALTER TABLE ONLY phone_pages
    ADD CONSTRAINT phone_pages_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY phone_pages
    ADD CONSTRAINT phone_pages_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY phone_usage
    ADD CONSTRAINT phone_usage_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY push_subscriptions
    ADD CONSTRAINT push_subscriptions_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY respond_tokens
    ADD CONSTRAINT respond_tokens_incident_id_fkey FOREIGN KEY (incident_id) REFERENCES incidents(id) ON DELETE CASCADE;

ALTER TABLE ONLY respond_tokens
    ADD CONSTRAINT respond_tokens_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY status_component_checks
    ADD CONSTRAINT status_component_checks_check_id_fkey FOREIGN KEY (check_id) REFERENCES checks(id) ON DELETE CASCADE;

ALTER TABLE ONLY status_component_checks
    ADD CONSTRAINT status_component_checks_component_id_fkey FOREIGN KEY (component_id) REFERENCES status_components(id) ON DELETE CASCADE;

ALTER TABLE ONLY status_component_phases
    ADD CONSTRAINT status_component_phases_component_id_fkey FOREIGN KEY (component_id) REFERENCES status_components(id) ON DELETE CASCADE;

ALTER TABLE ONLY status_component_phases
    ADD CONSTRAINT status_component_phases_report_id_fkey FOREIGN KEY (report_id) REFERENCES status_reports(id) ON DELETE CASCADE;

ALTER TABLE ONLY status_components
    ADD CONSTRAINT status_components_page_id_fkey FOREIGN KEY (page_id) REFERENCES status_pages(id) ON DELETE CASCADE;

ALTER TABLE ONLY status_deliveries
    ADD CONSTRAINT status_deliveries_report_id_fkey FOREIGN KEY (report_id) REFERENCES status_reports(id) ON DELETE CASCADE;

ALTER TABLE ONLY status_deliveries
    ADD CONSTRAINT status_deliveries_subscriber_id_fkey FOREIGN KEY (subscriber_id) REFERENCES status_subscribers(id) ON DELETE CASCADE;

ALTER TABLE ONLY status_deliveries
    ADD CONSTRAINT status_deliveries_update_id_fkey FOREIGN KEY (update_id) REFERENCES status_report_updates(id) ON DELETE CASCADE;

ALTER TABLE ONLY status_pages
    ADD CONSTRAINT status_pages_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY status_report_components
    ADD CONSTRAINT status_report_components_component_id_fkey FOREIGN KEY (component_id) REFERENCES status_components(id) ON DELETE CASCADE;

ALTER TABLE ONLY status_report_components
    ADD CONSTRAINT status_report_components_report_id_fkey FOREIGN KEY (report_id) REFERENCES status_reports(id) ON DELETE CASCADE;

ALTER TABLE ONLY status_report_incidents
    ADD CONSTRAINT status_report_incidents_incident_id_fkey FOREIGN KEY (incident_id) REFERENCES incidents(id) ON DELETE CASCADE;

ALTER TABLE ONLY status_report_incidents
    ADD CONSTRAINT status_report_incidents_report_id_fkey FOREIGN KEY (report_id) REFERENCES status_reports(id) ON DELETE CASCADE;

ALTER TABLE ONLY status_report_updates
    ADD CONSTRAINT status_report_updates_author_id_fkey FOREIGN KEY (author_id) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY status_report_updates
    ADD CONSTRAINT status_report_updates_report_id_fkey FOREIGN KEY (report_id) REFERENCES status_reports(id) ON DELETE CASCADE;

ALTER TABLE ONLY status_reports
    ADD CONSTRAINT status_reports_announcement_id_fkey FOREIGN KEY (announcement_id) REFERENCES maintenance_announcements(id) ON DELETE SET NULL;

ALTER TABLE ONLY status_reports
    ADD CONSTRAINT status_reports_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY status_reports
    ADD CONSTRAINT status_reports_page_id_fkey FOREIGN KEY (page_id) REFERENCES status_pages(id) ON DELETE CASCADE;

ALTER TABLE ONLY status_subscriber_components
    ADD CONSTRAINT status_subscriber_components_component_id_fkey FOREIGN KEY (component_id) REFERENCES status_components(id) ON DELETE CASCADE;

ALTER TABLE ONLY status_subscriber_components
    ADD CONSTRAINT status_subscriber_components_subscriber_id_fkey FOREIGN KEY (subscriber_id) REFERENCES status_subscribers(id) ON DELETE CASCADE;

ALTER TABLE ONLY status_subscribers
    ADD CONSTRAINT status_subscribers_page_id_fkey FOREIGN KEY (page_id) REFERENCES status_pages(id) ON DELETE CASCADE;

ALTER TABLE ONLY suite_channels
    ADD CONSTRAINT suite_channels_channel_id_fkey FOREIGN KEY (channel_id) REFERENCES alert_channels(id);

-- Triggers

CREATE TRIGGER incidents_number BEFORE INSERT ON incidents FOR EACH ROW EXECUTE FUNCTION incidents_number();

CREATE TRIGGER memberships_left_on_call AFTER DELETE ON memberships FOR EACH ROW EXECUTE FUNCTION schedules_member_left();

CREATE TRIGGER organizations_fallback_route AFTER INSERT ON organizations FOR EACH ROW EXECUTE FUNCTION alert_routes_fallback();
