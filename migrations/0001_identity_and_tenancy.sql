-- v0.1.0 baseline (1/6): identity, authentication, tenancy, RBAC, SSO/SCIM, OAuth, and control-plane plumbing.

-- Extensions

CREATE EXTENSION IF NOT EXISTS citext WITH SCHEMA public;

-- Tables

CREATE TABLE api_keys (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    name text NOT NULL,
    prefix text NOT NULL,
    token_hash bytea NOT NULL,
    role text NOT NULL,
    created_by uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    last_used_at timestamp with time zone,
    expires_at timestamp with time zone,
    revoked_at timestamp with time zone,
    scopes text[],
    trust_policy_id uuid,
    oidc_claims jsonb,
    agent_run_id uuid,
    custom_role_id uuid,
    ci_job uuid,
    CONSTRAINT api_keys_custom_role_base CHECK (((custom_role_id IS NULL) OR (role = ANY (ARRAY['viewer'::text, 'guest'::text])))),
    CONSTRAINT api_keys_role_check CHECK ((role = ANY (ARRAY['admin'::text, 'member'::text, 'viewer'::text, 'guest'::text])))
);

CREATE TABLE data_migrations (
    name text NOT NULL,
    applied_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE email_tokens (
    id uuid DEFAULT uuidv7() NOT NULL,
    user_id uuid NOT NULL,
    purpose text NOT NULL,
    token_hash bytea NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    used_at timestamp with time zone,
    CONSTRAINT email_tokens_purpose_check CHECK ((purpose = ANY (ARRAY['verify'::text, 'reset'::text])))
);

CREATE TABLE event_outbox (
    id bigint NOT NULL,
    payload text NOT NULL
);

CREATE TABLE group_roles (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    group_name text NOT NULL,
    role text NOT NULL,
    custom_role_id uuid,
    CONSTRAINT group_roles_custom_role_base CHECK (((custom_role_id IS NULL) OR (role = ANY (ARRAY['viewer'::text, 'guest'::text])))),
    CONSTRAINT group_roles_group_name_check CHECK (((length(group_name) >= 1) AND (length(group_name) <= 256))),
    CONSTRAINT group_roles_role_check CHECK ((role = ANY (ARRAY['admin'::text, 'member'::text, 'viewer'::text, 'guest'::text])))
);

CREATE TABLE idempotency_keys (
    org_id uuid NOT NULL,
    principal uuid NOT NULL,
    key text NOT NULL,
    fingerprint bytea NOT NULL,
    status smallint,
    content_type text,
    body bytea,
    locked_until timestamp with time zone,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    expires_at timestamp with time zone NOT NULL
);

CREATE TABLE identities (
    provider text NOT NULL,
    subject text NOT NULL,
    user_id uuid NOT NULL,
    email citext NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT identities_provider_check CHECK ((provider = ANY (ARRAY['github'::text, 'google'::text])))
);

CREATE TABLE invitation_projects (
    invitation_id uuid NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    role text NOT NULL,
    custom_role_id uuid,
    CONSTRAINT invitation_projects_custom_role_base CHECK (((custom_role_id IS NULL) OR (role = 'viewer'::text))),
    CONSTRAINT invitation_projects_role_check CHECK ((role = ANY (ARRAY['admin'::text, 'member'::text, 'viewer'::text])))
);

CREATE TABLE invitations (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    email citext NOT NULL,
    role text NOT NULL,
    token_hash bytea NOT NULL,
    invited_by uuid,
    expires_at timestamp with time zone NOT NULL,
    accepted_at timestamp with time zone,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    custom_role_id uuid,
    CONSTRAINT invitations_custom_role_base CHECK (((custom_role_id IS NULL) OR (role = ANY (ARRAY['viewer'::text, 'guest'::text])))),
    CONSTRAINT invitations_role_check CHECK ((role = ANY (ARRAY['admin'::text, 'member'::text, 'viewer'::text, 'guest'::text])))
);

CREATE TABLE issuer_keys (
    id uuid DEFAULT uuidv7() NOT NULL,
    private_key bytea NOT NULL,
    public_jwk jsonb NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE mail_outbox (
    id uuid DEFAULT uuidv7() NOT NULL,
    kind text NOT NULL,
    recipient text NOT NULL,
    message bytea,
    status text DEFAULT 'pending'::text NOT NULL,
    attempts integer DEFAULT 0 NOT NULL,
    last_error text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    next_attempt_at timestamp with time zone DEFAULT now() NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    sent_at timestamp with time zone,
    CONSTRAINT mail_outbox_check CHECK (((status = 'pending'::text) = (message IS NOT NULL))),
    CONSTRAINT mail_outbox_kind_check CHECK ((kind = ANY (ARRAY['verify'::text, 'invitation'::text, 'reset'::text, 'digest'::text, 'billing'::text, 'security'::text]))),
    CONSTRAINT mail_outbox_status_check CHECK ((status = ANY (ARRAY['pending'::text, 'sent'::text, 'expired'::text])))
);

CREATE TABLE memberships (
    org_id uuid NOT NULL,
    user_id uuid NOT NULL,
    role text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    suspended_at timestamp with time zone,
    scim_external_id text,
    custom_role_id uuid,
    CONSTRAINT memberships_custom_role_base CHECK (((custom_role_id IS NULL) OR (role = ANY (ARRAY['viewer'::text, 'guest'::text])))),
    CONSTRAINT memberships_role_check CHECK ((role = ANY (ARRAY['owner'::text, 'admin'::text, 'member'::text, 'viewer'::text, 'guest'::text])))
);

CREATE TABLE mfa_challenges (
    id uuid DEFAULT uuidv7() NOT NULL,
    user_id uuid NOT NULL,
    token_hash bytea NOT NULL,
    method text NOT NULL,
    redirect text DEFAULT '/'::text NOT NULL,
    attempts smallint DEFAULT 0 NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    CONSTRAINT mfa_challenges_method_check CHECK ((method = ANY (ARRAY['password'::text, 'oauth'::text])))
);

CREATE TABLE network_recovery_codes (
    org_id uuid NOT NULL,
    code_hash bytea NOT NULL,
    issued_to uuid NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE network_recovery_passes (
    session_id uuid NOT NULL,
    org_id uuid NOT NULL,
    expires_at timestamp with time zone NOT NULL
);

CREATE TABLE network_refusals_suppressed (
    org_id uuid NOT NULL,
    hour timestamp with time zone NOT NULL,
    refusals integer NOT NULL
);

CREATE TABLE oauth_clients (
    id text NOT NULL,
    kind text NOT NULL,
    name text NOT NULL,
    uri text,
    redirect_uris text[] NOT NULL,
    grant_types text[] NOT NULL,
    secret_hash bytea,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    refresh_at timestamp with time zone,
    CONSTRAINT oauth_clients_kind_check CHECK ((kind = ANY (ARRAY['registered'::text, 'metadata_document'::text, 'first_party'::text])))
);

CREATE TABLE oauth_codes (
    code_hash bytea NOT NULL,
    grant_id uuid NOT NULL,
    code_challenge text NOT NULL,
    redirect_uri text NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    used_at timestamp with time zone
);

CREATE TABLE oauth_grant_orgs (
    grant_id uuid NOT NULL,
    org_id uuid NOT NULL,
    user_id uuid NOT NULL,
    project_id uuid,
    scopes text[] NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE oauth_grants (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid,
    user_id uuid NOT NULL,
    client_id text NOT NULL,
    client_name text NOT NULL,
    redirect_uri text,
    scopes text[] NOT NULL,
    resource text NOT NULL,
    sso_org_id uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    last_used_at timestamp with time zone,
    revoked_at timestamp with time zone,
    device_name text,
    second_factor boolean DEFAULT false NOT NULL
);

CREATE TABLE oauth_requests (
    id uuid DEFAULT uuidv7() NOT NULL,
    client_id text NOT NULL,
    redirect_uri text,
    state text,
    code_challenge text,
    scopes text[] NOT NULL,
    resource text NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    device_name text,
    user_code text,
    device_code_hash bytea,
    poll_seconds integer,
    polled_at timestamp with time zone,
    grant_id uuid,
    denied_at timestamp with time zone,
    CONSTRAINT oauth_requests_flow CHECK ((((redirect_uri IS NOT NULL) AND (code_challenge IS NOT NULL) AND (device_code_hash IS NULL)) OR ((redirect_uri IS NULL) AND (device_code_hash IS NOT NULL) AND (user_code IS NOT NULL) AND (poll_seconds IS NOT NULL))))
);

CREATE TABLE oauth_tokens (
    id uuid DEFAULT uuidv7() NOT NULL,
    grant_id uuid NOT NULL,
    kind text NOT NULL,
    token_hash bytea NOT NULL,
    scopes text[] NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    rotated_at timestamp with time zone,
    revoked_at timestamp with time zone,
    CONSTRAINT oauth_tokens_kind_check CHECK ((kind = ANY (ARRAY['access'::text, 'refresh'::text])))
);

CREATE TABLE org_domains (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    domain citext NOT NULL,
    token text NOT NULL,
    verified_at timestamp with time zone,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT org_domains_domain_check CHECK ((domain OPERATOR(public.~) '^([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}$'::citext))
);

CREATE TABLE org_keys (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    wrapped bytea NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    retired_at timestamp with time zone
);

CREATE TABLE org_networks (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    cidr cidr NOT NULL,
    note text DEFAULT ''::text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT org_networks_note_check CHECK ((length(note) <= 200))
);

CREATE TABLE org_roles (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    name text NOT NULL,
    description text DEFAULT ''::text NOT NULL,
    base text NOT NULL,
    org_actions text[] DEFAULT '{}'::text[] NOT NULL,
    project_actions text[] DEFAULT '{}'::text[] NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT org_roles_base_check CHECK ((base = ANY (ARRAY['viewer'::text, 'guest'::text]))),
    CONSTRAINT org_roles_description_check CHECK ((length(description) <= 500)),
    CONSTRAINT org_roles_name_check CHECK (((length(name) >= 1) AND (length(name) <= 80)))
);

CREATE TABLE organizations (
    id uuid DEFAULT uuidv7() NOT NULL,
    slug text NOT NULL,
    name text NOT NULL,
    digest_sent_at timestamp with time zone,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    require_mfa boolean DEFAULT false NOT NULL,
    run_retention_days integer,
    artifact_retention_days integer,
    audit_retention_days integer,
    trace_capture text,
    video_capture text,
    deletion_requested_at timestamp with time zone,
    video_retention_days integer,
    members_create_projects boolean DEFAULT true NOT NULL,
    session_replays boolean,
    agents_allowed boolean DEFAULT true NOT NULL,
    agent_scopes text[],
    agent_clients_limited boolean DEFAULT false NOT NULL,
    agent_client_hosts text[] DEFAULT '{}'::text[] NOT NULL,
    agent_client_ids text[] DEFAULT '{}'::text[] NOT NULL,
    incident_count integer DEFAULT 0 NOT NULL,
    CONSTRAINT organizations_artifact_retention_days_check CHECK (((artifact_retention_days >= 1) AND (artifact_retention_days <= 3650))),
    CONSTRAINT organizations_audit_retention_days_check CHECK (((audit_retention_days >= 1) AND (audit_retention_days <= 3650))),
    CONSTRAINT organizations_run_retention_days_check CHECK (((run_retention_days >= 1) AND (run_retention_days <= 3650))),
    CONSTRAINT organizations_slug_check CHECK ((slug ~ '^[a-z0-9][a-z0-9-]{1,38}[a-z0-9]$'::text)),
    CONSTRAINT organizations_slug_reserved CHECK ((slug <> ALL (ARRAY['account'::text, 'api'::text, 'assets'::text, 'authorize'::text, 'device'::text, 'docs'::text, 'forgot-password'::text, 'install'::text, 'invite'::text, 'login'::text, 'mcp'::text, 'network-recovery'::text, 'onboarding'::text, 'orgs'::text, 'ping'::text, 'reset-password'::text, 'respond'::text, 'runner'::text, 'scim'::text, 'shared'::text, 'signup'::text, 'sockets'::text, 'status'::text, 'trace'::text, 'tunnel'::text, 'verify-email'::text]))),
    CONSTRAINT organizations_trace_capture_check CHECK ((trace_capture = ANY (ARRAY['never'::text, 'on_failure'::text, 'always'::text]))),
    CONSTRAINT organizations_video_capture_check CHECK ((video_capture = ANY (ARRAY['never'::text, 'on_failure'::text, 'always'::text]))),
    CONSTRAINT organizations_video_retention_days_check CHECK (((video_retention_days >= 1) AND (video_retention_days <= 3650)))
);

CREATE TABLE passkey_ceremonies (
    id uuid DEFAULT uuidv7() NOT NULL,
    kind text NOT NULL,
    user_id uuid,
    token_hash bytea,
    state bytea NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    CONSTRAINT passkey_ceremonies_kind_check CHECK ((kind = ANY (ARRAY['register'::text, 'sign_in'::text, 'second_factor'::text, 'verify'::text])))
);

CREATE TABLE passkey_sign_ins_spent (
    challenge bytea NOT NULL,
    expires_at timestamp with time zone NOT NULL
);

CREATE TABLE passkeys (
    id uuid DEFAULT uuidv7() NOT NULL,
    user_id uuid NOT NULL,
    name text NOT NULL,
    credential_id bytea NOT NULL,
    transports smallint NOT NULL,
    static_state bytea NOT NULL,
    dynamic_state bytea NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    last_used_at timestamp with time zone,
    CONSTRAINT passkeys_name_check CHECK (((length(name) >= 1) AND (length(name) <= 80)))
);

CREATE TABLE periodic_work (
    name text NOT NULL,
    due_at timestamp with time zone NOT NULL
);

CREATE TABLE platform_conditions (
    condition text NOT NULL,
    bad_since timestamp with time zone,
    alerted_at timestamp with time zone,
    detail text,
    memory jsonb DEFAULT '{}'::jsonb NOT NULL,
    checked_at timestamp with time zone DEFAULT '-infinity'::timestamp with time zone NOT NULL
);

CREATE TABLE project_members (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    user_id uuid,
    group_name text,
    key_id uuid,
    role text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    custom_role_id uuid,
    CONSTRAINT project_members_check CHECK ((num_nonnulls(user_id, group_name, key_id) = 1)),
    CONSTRAINT project_members_custom_role_base CHECK (((custom_role_id IS NULL) OR (role = 'viewer'::text))),
    CONSTRAINT project_members_group_name_check CHECK (((length(group_name) >= 1) AND (length(group_name) <= 256))),
    CONSTRAINT project_members_role_check CHECK ((role = ANY (ARRAY['admin'::text, 'member'::text, 'viewer'::text])))
);

CREATE TABLE project_signing_keys (
    id uuid DEFAULT gen_random_uuid() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    key_id text NOT NULL,
    algorithm text DEFAULT 'ed25519'::text NOT NULL,
    public_key_jwk jsonb NOT NULL,
    private_key_encrypted bytea NOT NULL,
    state text DEFAULT 'active'::text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    expires_at timestamp with time zone,
    revoked_at timestamp with time zone,
    CONSTRAINT project_signing_keys_algorithm_check CHECK ((algorithm = 'ed25519'::text)),
    CONSTRAINT project_signing_keys_state_check CHECK ((state = ANY (ARRAY['active'::text, 'retiring'::text, 'revoked'::text])))
);

CREATE TABLE project_slugs (
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    slug text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    replaced_at timestamp with time zone,
    freed_at timestamp with time zone,
    CONSTRAINT project_slugs_slug_check CHECK (((slug ~ '^[a-z0-9][a-z0-9-]{0,62}$'::text) AND (slug <> ALL (ARRAY['settings'::text, 'incidents'::text, 'reports'::text, 'status-pages'::text, 'maintenance'::text, 'projects'::text, 'new'::text, 'account'::text, 'admin'::text, 'go'::text, 'checks'::text, 'runs'::text, 'suites'::text, 'sessions'::text, 'drafts'::text, 'agent-runs'::text, 'tunnels'::text, 'locations'::text, 'alerts'::text, 'variables'::text, 'usage'::text])) AND (slug !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'::text)))
);

CREATE TABLE project_visits (
    user_id uuid NOT NULL,
    project_id uuid NOT NULL,
    visited_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE projects (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    slug text NOT NULL,
    name text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    visual_baselines text DEFAULT 'repository'::text NOT NULL,
    visual_branch text DEFAULT 'main'::text NOT NULL,
    visual_missing text DEFAULT 'new'::text NOT NULL,
    default_access text DEFAULT 'member'::text NOT NULL,
    description text DEFAULT ''::text NOT NULL,
    created_by uuid,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    archived_at timestamp with time zone,
    archived_by_user uuid,
    archived_by_key uuid,
    deleted_at timestamp with time zone,
    deleted_by_user uuid,
    deleted_by_key uuid,
    agent_incidents boolean DEFAULT false NOT NULL,
    agent_autonomy text DEFAULT 'suggest'::text NOT NULL,
    agent_budgets jsonb DEFAULT '{}'::jsonb NOT NULL,
    reopen_cooldown_seconds integer DEFAULT 300 NOT NULL,
    incident_grouping_window_seconds integer DEFAULT 300 NOT NULL,
    CONSTRAINT projects_agent_autonomy_check CHECK ((agent_autonomy = ANY (ARRAY['suggest'::text, 'checks'::text, 'full'::text]))),
    CONSTRAINT projects_default_access_check CHECK ((default_access = ANY (ARRAY['none'::text, 'viewer'::text, 'member'::text, 'admin'::text]))),
    CONSTRAINT projects_description_check CHECK ((length(description) <= 500)),
    CONSTRAINT projects_slug_check CHECK ((slug ~ '^[a-z0-9][a-z0-9-]{0,62}$'::text)),
    CONSTRAINT projects_slug_reserved CHECK (((slug <> ALL (ARRAY['settings'::text, 'incidents'::text, 'reports'::text, 'status-pages'::text, 'maintenance'::text, 'projects'::text, 'new'::text, 'account'::text, 'admin'::text, 'go'::text, 'checks'::text, 'runs'::text, 'suites'::text, 'sessions'::text, 'drafts'::text, 'agent-runs'::text, 'tunnels'::text, 'locations'::text, 'alerts'::text, 'variables'::text, 'usage'::text])) AND (slug !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'::text))),
    CONSTRAINT projects_visual_baselines_check CHECK ((visual_baselines = ANY (ARRAY['repository'::text, 'managed'::text]))),
    CONSTRAINT projects_visual_missing_check CHECK ((visual_missing = ANY (ARRAY['new'::text, 'fail'::text])))
);

CREATE UNLOGGED TABLE rate_limits (
    key text NOT NULL,
    tat timestamp with time zone NOT NULL
)
WITH (fillfactor='70');

CREATE TABLE recovery_codes (
    user_id uuid NOT NULL,
    code_hash bytea NOT NULL,
    used_at timestamp with time zone
);

CREATE TABLE replicas (
    id uuid NOT NULL,
    version text NOT NULL,
    operator_key text NOT NULL,
    internal_url text,
    clock_skew_ms integer DEFAULT 0 NOT NULL,
    started_at timestamp with time zone NOT NULL,
    seen_at timestamp with time zone DEFAULT now() NOT NULL,
    runs_jobs boolean DEFAULT false NOT NULL
);

CREATE TABLE saml_replay (
    org_id uuid NOT NULL,
    kind text NOT NULL,
    value text NOT NULL,
    expires_at timestamp with time zone NOT NULL
);

CREATE TABLE saml_sp_keys (
    org_id uuid NOT NULL,
    private_key bytea NOT NULL,
    certificate text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE saved_view_defaults (
    user_id uuid NOT NULL,
    org_id uuid NOT NULL,
    scope uuid NOT NULL,
    list text NOT NULL,
    view_id uuid NOT NULL
);

CREATE TABLE saved_views (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid,
    list text NOT NULL,
    name text NOT NULL,
    owner_id uuid NOT NULL,
    shared boolean DEFAULT false NOT NULL,
    state jsonb DEFAULT '{}'::jsonb NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    scope uuid GENERATED ALWAYS AS (COALESCE(project_id, '00000000-0000-0000-0000-000000000000'::uuid)) STORED,
    CONSTRAINT saved_views_check CHECK (((NOT shared) OR (project_id IS NOT NULL))),
    CONSTRAINT saved_views_list_check CHECK ((list = ANY (ARRAY['checks'::text, 'runs'::text, 'incidents'::text, 'suite_runs'::text, 'sessions'::text]))),
    CONSTRAINT saved_views_name_check CHECK (((length(name) >= 1) AND (length(name) <= 80)))
);

CREATE TABLE scim_group_members (
    group_id uuid NOT NULL,
    user_id uuid NOT NULL
);

CREATE TABLE scim_groups (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    display_name text NOT NULL,
    external_id text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT scim_groups_display_name_check CHECK (((length(display_name) >= 1) AND (length(display_name) <= 256)))
);

CREATE TABLE scim_tokens (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    name text NOT NULL,
    prefix text NOT NULL,
    token_hash bytea NOT NULL,
    created_by uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    last_used_at timestamp with time zone,
    revoked_at timestamp with time zone
);

CREATE TABLE sessions (
    id uuid DEFAULT uuidv7() NOT NULL,
    user_id uuid NOT NULL,
    token_hash bytea NOT NULL,
    user_agent text,
    ip inet,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    last_seen_at timestamp with time zone DEFAULT now() NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    method text DEFAULT 'password'::text NOT NULL,
    sso_org_id uuid,
    second_factor boolean DEFAULT false NOT NULL,
    CONSTRAINT sessions_method_check CHECK ((method = ANY (ARRAY['password'::text, 'oauth'::text, 'sso'::text, 'passkey'::text])))
);

CREATE TABLE setup_dismissals (
    user_id uuid NOT NULL,
    project_id uuid NOT NULL,
    dismissed_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE share_links (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    kind text NOT NULL,
    object_id uuid NOT NULL,
    token_hash bytea NOT NULL,
    created_by uuid,
    api_key_id uuid,
    created_by_name text,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    revoked_at timestamp with time zone,
    revoked_by text,
    opens integer DEFAULT 0 NOT NULL,
    last_opened_at timestamp with time zone,
    audited_open_at timestamp with time zone,
    CONSTRAINT share_links_kind_check CHECK ((kind = ANY (ARRAY['run'::text, 'suite_run'::text, 'incident'::text, 'session'::text])))
);

CREATE TABLE sso_connections (
    org_id uuid NOT NULL,
    issuer text,
    client_id text,
    client_secret bytea,
    enabled boolean DEFAULT false NOT NULL,
    require_sso boolean DEFAULT false NOT NULL,
    jit boolean DEFAULT true NOT NULL,
    default_role text DEFAULT 'member'::text NOT NULL,
    groups_claim text DEFAULT 'groups'::text NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    protocol text DEFAULT 'oidc'::text NOT NULL,
    saml_metadata_url text,
    saml_metadata text,
    saml_idp_entity_id text,
    saml_email_attribute text,
    saml_name_attribute text,
    CONSTRAINT sso_connections_complete CHECK (
CASE protocol
    WHEN 'oidc'::text THEN ((issuer IS NOT NULL) AND (client_id IS NOT NULL) AND (client_secret IS NOT NULL))
    ELSE ((saml_metadata IS NOT NULL) AND (saml_idp_entity_id IS NOT NULL))
END),
    CONSTRAINT sso_connections_default_role_check CHECK ((default_role = ANY (ARRAY['admin'::text, 'member'::text, 'viewer'::text, 'guest'::text]))),
    CONSTRAINT sso_connections_protocol_check CHECK ((protocol = ANY (ARRAY['oidc'::text, 'saml'::text])))
);

CREATE TABLE sso_identities (
    org_id uuid NOT NULL,
    subject text NOT NULL,
    user_id uuid NOT NULL,
    email citext NOT NULL,
    groups text[] DEFAULT '{}'::text[] NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    last_login_at timestamp with time zone DEFAULT now() NOT NULL
);

CREATE TABLE sso_logins (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    state_hash bytea NOT NULL,
    browser_hash bytea NOT NULL,
    nonce text NOT NULL,
    verifier text NOT NULL,
    redirect text NOT NULL,
    expires_at timestamp with time zone NOT NULL,
    used_at timestamp with time zone,
    saml_request_id text,
    saml_response text,
    saml_relay_state text,
    finish_hash bytea
);

CREATE TABLE trust_policies (
    id uuid DEFAULT uuidv7() NOT NULL,
    org_id uuid NOT NULL,
    project_id uuid NOT NULL,
    name text NOT NULL,
    provider text NOT NULL,
    issuer text NOT NULL,
    audience text NOT NULL,
    conditions jsonb DEFAULT '[]'::jsonb NOT NULL,
    scopes text[] NOT NULL,
    enabled boolean DEFAULT true NOT NULL,
    created_by uuid,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    updated_at timestamp with time zone DEFAULT now() NOT NULL,
    CONSTRAINT trust_policies_provider_check CHECK ((provider = ANY (ARRAY['github'::text, 'gitlab'::text, 'buildkite'::text, 'custom'::text])))
);

CREATE TABLE trust_policy_environments (
    policy_id uuid NOT NULL,
    project_id uuid NOT NULL,
    environment_id uuid NOT NULL
);

CREATE TABLE users (
    id uuid DEFAULT uuidv7() NOT NULL,
    email citext NOT NULL,
    name text NOT NULL,
    password_hash text,
    email_verified_at timestamp with time zone,
    is_staff boolean DEFAULT false NOT NULL,
    weekly_digest boolean DEFAULT true NOT NULL,
    created_at timestamp with time zone DEFAULT now() NOT NULL,
    totp_secret bytea,
    totp_enabled_at timestamp with time zone,
    totp_last_step bigint,
    theme text DEFAULT 'system'::text NOT NULL,
    CONSTRAINT users_theme_check CHECK ((theme = ANY (ARRAY['system'::text, 'light'::text, 'dark'::text])))
);

-- Sequences

ALTER TABLE event_outbox ALTER COLUMN id ADD GENERATED ALWAYS AS IDENTITY (
    SEQUENCE NAME event_outbox_id_seq
    START WITH 1
    INCREMENT BY 1
    NO MINVALUE
    NO MAXVALUE
    CACHE 1
);

-- Constraints

ALTER TABLE ONLY api_keys
    ADD CONSTRAINT api_keys_org_id_id_key UNIQUE (org_id, id);

ALTER TABLE ONLY api_keys
    ADD CONSTRAINT api_keys_pkey PRIMARY KEY (id);

ALTER TABLE ONLY api_keys
    ADD CONSTRAINT api_keys_token_hash_key UNIQUE (token_hash);

ALTER TABLE ONLY data_migrations
    ADD CONSTRAINT data_migrations_pkey PRIMARY KEY (name);

ALTER TABLE ONLY email_tokens
    ADD CONSTRAINT email_tokens_pkey PRIMARY KEY (id);

ALTER TABLE ONLY email_tokens
    ADD CONSTRAINT email_tokens_token_hash_key UNIQUE (token_hash);

ALTER TABLE ONLY event_outbox
    ADD CONSTRAINT event_outbox_pkey PRIMARY KEY (id);

ALTER TABLE ONLY group_roles
    ADD CONSTRAINT group_roles_pkey PRIMARY KEY (id);

ALTER TABLE ONLY idempotency_keys
    ADD CONSTRAINT idempotency_keys_pkey PRIMARY KEY (org_id, principal, key);

ALTER TABLE ONLY identities
    ADD CONSTRAINT identities_pkey PRIMARY KEY (provider, subject);

ALTER TABLE ONLY invitation_projects
    ADD CONSTRAINT invitation_projects_pkey PRIMARY KEY (invitation_id, project_id);

ALTER TABLE ONLY invitations
    ADD CONSTRAINT invitations_pkey PRIMARY KEY (id);

ALTER TABLE ONLY invitations
    ADD CONSTRAINT invitations_token_hash_key UNIQUE (token_hash);

ALTER TABLE ONLY issuer_keys
    ADD CONSTRAINT issuer_keys_pkey PRIMARY KEY (id);

ALTER TABLE ONLY mail_outbox
    ADD CONSTRAINT mail_outbox_pkey PRIMARY KEY (id);

ALTER TABLE ONLY memberships
    ADD CONSTRAINT memberships_pkey PRIMARY KEY (org_id, user_id);

ALTER TABLE ONLY mfa_challenges
    ADD CONSTRAINT mfa_challenges_pkey PRIMARY KEY (id);

ALTER TABLE ONLY mfa_challenges
    ADD CONSTRAINT mfa_challenges_token_hash_key UNIQUE (token_hash);

ALTER TABLE ONLY network_recovery_codes
    ADD CONSTRAINT network_recovery_codes_pkey PRIMARY KEY (org_id, issued_to);

ALTER TABLE ONLY network_recovery_passes
    ADD CONSTRAINT network_recovery_passes_pkey PRIMARY KEY (session_id, org_id);

ALTER TABLE ONLY network_refusals_suppressed
    ADD CONSTRAINT network_refusals_suppressed_pkey PRIMARY KEY (org_id, hour);

ALTER TABLE ONLY oauth_clients
    ADD CONSTRAINT oauth_clients_pkey PRIMARY KEY (id);

ALTER TABLE ONLY oauth_codes
    ADD CONSTRAINT oauth_codes_pkey PRIMARY KEY (code_hash);

ALTER TABLE ONLY oauth_grant_orgs
    ADD CONSTRAINT oauth_grant_orgs_pkey PRIMARY KEY (grant_id, org_id);

ALTER TABLE ONLY oauth_grants
    ADD CONSTRAINT oauth_grants_pkey PRIMARY KEY (id);

ALTER TABLE ONLY oauth_requests
    ADD CONSTRAINT oauth_requests_device_code_hash_key UNIQUE (device_code_hash);

ALTER TABLE ONLY oauth_requests
    ADD CONSTRAINT oauth_requests_pkey PRIMARY KEY (id);

ALTER TABLE ONLY oauth_requests
    ADD CONSTRAINT oauth_requests_user_code_key UNIQUE (user_code);

ALTER TABLE ONLY oauth_tokens
    ADD CONSTRAINT oauth_tokens_pkey PRIMARY KEY (id);

ALTER TABLE ONLY oauth_tokens
    ADD CONSTRAINT oauth_tokens_token_hash_key UNIQUE (token_hash);

ALTER TABLE ONLY org_domains
    ADD CONSTRAINT org_domains_org_id_domain_key UNIQUE (org_id, domain);

ALTER TABLE ONLY org_domains
    ADD CONSTRAINT org_domains_pkey PRIMARY KEY (id);

ALTER TABLE ONLY org_keys
    ADD CONSTRAINT org_keys_pkey PRIMARY KEY (id);

ALTER TABLE ONLY org_networks
    ADD CONSTRAINT org_networks_org_id_cidr_key UNIQUE (org_id, cidr);

ALTER TABLE ONLY org_networks
    ADD CONSTRAINT org_networks_pkey PRIMARY KEY (id);

ALTER TABLE ONLY org_roles
    ADD CONSTRAINT org_roles_org_id_id_key UNIQUE (org_id, id);

ALTER TABLE ONLY org_roles
    ADD CONSTRAINT org_roles_pkey PRIMARY KEY (id);

ALTER TABLE ONLY organizations
    ADD CONSTRAINT organizations_pkey PRIMARY KEY (id);

ALTER TABLE ONLY organizations
    ADD CONSTRAINT organizations_slug_key UNIQUE (slug);

ALTER TABLE ONLY passkey_ceremonies
    ADD CONSTRAINT passkey_ceremonies_pkey PRIMARY KEY (id);

ALTER TABLE ONLY passkey_ceremonies
    ADD CONSTRAINT passkey_ceremonies_token_hash_key UNIQUE (token_hash);

ALTER TABLE ONLY passkey_sign_ins_spent
    ADD CONSTRAINT passkey_sign_ins_spent_pkey PRIMARY KEY (challenge);

ALTER TABLE ONLY passkeys
    ADD CONSTRAINT passkeys_credential UNIQUE (credential_id);

ALTER TABLE ONLY passkeys
    ADD CONSTRAINT passkeys_pkey PRIMARY KEY (id);

ALTER TABLE ONLY periodic_work
    ADD CONSTRAINT periodic_work_pkey PRIMARY KEY (name);

ALTER TABLE ONLY platform_conditions
    ADD CONSTRAINT platform_conditions_pkey PRIMARY KEY (condition);

ALTER TABLE ONLY project_members
    ADD CONSTRAINT project_members_pkey PRIMARY KEY (id);

ALTER TABLE ONLY project_members
    ADD CONSTRAINT project_members_project_id_group_name_key UNIQUE (project_id, group_name);

ALTER TABLE ONLY project_members
    ADD CONSTRAINT project_members_project_id_key_id_key UNIQUE (project_id, key_id);

ALTER TABLE ONLY project_members
    ADD CONSTRAINT project_members_project_id_user_id_key UNIQUE (project_id, user_id);

ALTER TABLE ONLY project_signing_keys
    ADD CONSTRAINT project_signing_keys_pkey PRIMARY KEY (id);

ALTER TABLE ONLY project_signing_keys
    ADD CONSTRAINT project_signing_keys_project_id_key_id_key UNIQUE (project_id, key_id);

ALTER TABLE ONLY project_slugs
    ADD CONSTRAINT project_slugs_pkey PRIMARY KEY (project_id, slug);

ALTER TABLE ONLY project_visits
    ADD CONSTRAINT project_visits_pkey PRIMARY KEY (user_id, project_id);

ALTER TABLE ONLY projects
    ADD CONSTRAINT projects_org_id_id_key UNIQUE (org_id, id);

ALTER TABLE ONLY projects
    ADD CONSTRAINT projects_pkey PRIMARY KEY (id);

ALTER TABLE ONLY rate_limits
    ADD CONSTRAINT rate_limits_pkey PRIMARY KEY (key);

ALTER TABLE ONLY recovery_codes
    ADD CONSTRAINT recovery_codes_pkey PRIMARY KEY (user_id, code_hash);

ALTER TABLE ONLY replicas
    ADD CONSTRAINT replicas_pkey PRIMARY KEY (id);

ALTER TABLE ONLY saml_replay
    ADD CONSTRAINT saml_replay_pkey PRIMARY KEY (org_id, kind, value);

ALTER TABLE ONLY saml_sp_keys
    ADD CONSTRAINT saml_sp_keys_pkey PRIMARY KEY (org_id);

ALTER TABLE ONLY saved_view_defaults
    ADD CONSTRAINT saved_view_defaults_pkey PRIMARY KEY (user_id, org_id, scope, list);

ALTER TABLE ONLY saved_views
    ADD CONSTRAINT saved_views_pkey PRIMARY KEY (id);

ALTER TABLE ONLY scim_group_members
    ADD CONSTRAINT scim_group_members_pkey PRIMARY KEY (group_id, user_id);

ALTER TABLE ONLY scim_groups
    ADD CONSTRAINT scim_groups_org_id_display_name_key UNIQUE (org_id, display_name);

ALTER TABLE ONLY scim_groups
    ADD CONSTRAINT scim_groups_pkey PRIMARY KEY (id);

ALTER TABLE ONLY scim_tokens
    ADD CONSTRAINT scim_tokens_pkey PRIMARY KEY (id);

ALTER TABLE ONLY scim_tokens
    ADD CONSTRAINT scim_tokens_token_hash_key UNIQUE (token_hash);

ALTER TABLE ONLY sessions
    ADD CONSTRAINT sessions_pkey PRIMARY KEY (id);

ALTER TABLE ONLY sessions
    ADD CONSTRAINT sessions_token_hash_key UNIQUE (token_hash);

ALTER TABLE ONLY setup_dismissals
    ADD CONSTRAINT setup_dismissals_pkey PRIMARY KEY (user_id, project_id);

ALTER TABLE ONLY share_links
    ADD CONSTRAINT share_links_pkey PRIMARY KEY (id);

ALTER TABLE ONLY share_links
    ADD CONSTRAINT share_links_token_hash_key UNIQUE (token_hash);

ALTER TABLE ONLY sso_connections
    ADD CONSTRAINT sso_connections_pkey PRIMARY KEY (org_id);

ALTER TABLE ONLY sso_identities
    ADD CONSTRAINT sso_identities_pkey PRIMARY KEY (org_id, subject);

ALTER TABLE ONLY sso_logins
    ADD CONSTRAINT sso_logins_finish_hash_key UNIQUE (finish_hash);

ALTER TABLE ONLY sso_logins
    ADD CONSTRAINT sso_logins_pkey PRIMARY KEY (id);

ALTER TABLE ONLY sso_logins
    ADD CONSTRAINT sso_logins_state_hash_key UNIQUE (state_hash);

ALTER TABLE ONLY trust_policies
    ADD CONSTRAINT trust_policies_pkey PRIMARY KEY (id);

ALTER TABLE ONLY trust_policies
    ADD CONSTRAINT trust_policies_project_id_name_key UNIQUE (project_id, name);

ALTER TABLE ONLY trust_policy_environments
    ADD CONSTRAINT trust_policy_environments_pkey PRIMARY KEY (policy_id, environment_id);

ALTER TABLE ONLY users
    ADD CONSTRAINT users_email_key UNIQUE (email);

ALTER TABLE ONLY users
    ADD CONSTRAINT users_pkey PRIMARY KEY (id);

-- Functions

CREATE FUNCTION oauth_grant_left_empty() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  PERFORM 1 FROM oauth_grants WHERE id = OLD.grant_id FOR UPDATE;
  IF NOT EXISTS (SELECT 1 FROM oauth_grant_orgs WHERE grant_id = OLD.grant_id) THEN
    UPDATE oauth_grants SET revoked_at = now() WHERE id = OLD.grant_id AND revoked_at IS NULL;
    UPDATE oauth_tokens SET revoked_at = now() WHERE grant_id = OLD.grant_id AND revoked_at IS NULL;
  END IF;
  RETURN NULL;
END $$;

CREATE FUNCTION oauth_grant_org_column() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
  IF NEW.org_id IS NOT NULL THEN
    INSERT INTO oauth_grant_orgs (grant_id, org_id, user_id, scopes)
    VALUES (NEW.id, NEW.org_id, NEW.user_id, NEW.scopes)
    ON CONFLICT DO NOTHING;
  END IF;
  RETURN NULL;
END $$;

CREATE FUNCTION org_network_admits(org uuid, ip inet) RETURNS boolean
    LANGUAGE sql STABLE
    AS $$
  SELECT NOT EXISTS (SELECT 1 FROM org_networks WHERE org_id = org)
      OR (ip IS NOT NULL AND EXISTS (SELECT 1 FROM org_networks WHERE org_id = org AND ip <<= cidr))
$$;

CREATE FUNCTION rate_limit_take(keys text[], intervals double precision[], windows double precision[]) RETURNS TABLE(key text, allowed boolean, ahead double precision)
    LANGUAGE plpgsql
    AS $$
DECLARE
  instant timestamptz := clock_timestamp();
  arrivals timestamptz[] := '{}';
  room boolean[] := '{}';
  everyone boolean := true;
  i int;
  arrival timestamptz;
BEGIN
  FOR i IN 1 .. cardinality(keys) LOOP
    -- An upsert takes the row's lock in the same statement that finds or
    -- creates it, so a concurrent sweep cannot delete it in between.
    INSERT INTO rate_limits AS r (key, tat) VALUES (keys[i], instant)
    ON CONFLICT ON CONSTRAINT rate_limits_pkey DO UPDATE SET tat = r.tat
    RETURNING greatest(r.tat, instant) INTO arrival;
    arrivals := arrivals || arrival;
    room := room || (arrival + make_interval(secs => intervals[i]) - instant <= make_interval(secs => windows[i]));
    everyone := everyone AND room[i];
  END LOOP;
  FOR i IN 1 .. cardinality(keys) LOOP
    IF everyone THEN
      UPDATE rate_limits r SET tat = arrivals[i] + make_interval(secs => intervals[i]) WHERE r.key = keys[i];
      key := keys[i];
      allowed := true;
      ahead := extract(epoch FROM arrivals[i] + make_interval(secs => intervals[i]) - instant);
    ELSE
      key := keys[i];
      allowed := room[i];
      ahead := extract(epoch FROM arrivals[i] - instant);
    END IF;
    RETURN NEXT;
  END LOOP;
END
$$;

CREATE FUNCTION uuid_floor(ts timestamp with time zone) RETURNS uuid
    LANGUAGE sql IMMUTABLE PARALLEL SAFE
    AS $$
  SELECT (substr(h, 1, 8) || '-' || substr(h, 9, 4) || '-0000-0000-000000000000')::uuid
  FROM (SELECT lpad(to_hex((extract(epoch FROM ts) * 1000)::bigint), 12, '0') AS h) AS t
$$;

-- Indexes

CREATE UNIQUE INDEX api_keys_agent_run ON api_keys USING btree (agent_run_id) WHERE (agent_run_id IS NOT NULL);

CREATE INDEX api_keys_custom_role ON api_keys USING btree (custom_role_id) WHERE (custom_role_id IS NOT NULL);

CREATE INDEX api_keys_org ON api_keys USING btree (org_id);

CREATE INDEX api_keys_trust_policy ON api_keys USING btree (trust_policy_id) WHERE (trust_policy_id IS NOT NULL);

CREATE INDEX group_roles_custom_role ON group_roles USING btree (custom_role_id) WHERE (custom_role_id IS NOT NULL);

CREATE UNIQUE INDEX group_roles_unique ON group_roles USING btree (org_id, group_name);

CREATE INDEX idempotency_keys_expiry ON idempotency_keys USING btree (expires_at);

CREATE INDEX identities_user ON identities USING btree (user_id);

CREATE INDEX invitation_projects_custom_role ON invitation_projects USING btree (custom_role_id) WHERE (custom_role_id IS NOT NULL);

CREATE INDEX invitations_custom_role ON invitations USING btree (custom_role_id) WHERE (custom_role_id IS NOT NULL);

CREATE INDEX invitations_org ON invitations USING btree (org_id) WHERE (accepted_at IS NULL);

CREATE INDEX mail_outbox_due ON mail_outbox USING btree (next_attempt_at) WHERE (status = 'pending'::text);

CREATE INDEX memberships_custom_role ON memberships USING btree (custom_role_id) WHERE (custom_role_id IS NOT NULL);

CREATE INDEX memberships_user ON memberships USING btree (user_id);

CREATE INDEX mfa_challenges_expiry ON mfa_challenges USING btree (expires_at);

CREATE INDEX oauth_clients_registered ON oauth_clients USING btree (created_at) WHERE (kind = 'registered'::text);

CREATE INDEX oauth_codes_grant ON oauth_codes USING btree (grant_id);

CREATE INDEX oauth_grant_orgs_org ON oauth_grant_orgs USING btree (org_id, grant_id DESC);

CREATE INDEX oauth_grants_client ON oauth_grants USING btree (client_id);

CREATE INDEX oauth_grants_org ON oauth_grants USING btree (org_id, id DESC) WHERE (revoked_at IS NULL);

CREATE INDEX oauth_grants_user ON oauth_grants USING btree (user_id) WHERE (revoked_at IS NULL);

CREATE INDEX oauth_requests_expiry ON oauth_requests USING btree (expires_at);

CREATE INDEX oauth_tokens_expiry ON oauth_tokens USING btree (expires_at);

CREATE INDEX oauth_tokens_grant ON oauth_tokens USING btree (grant_id);

CREATE UNIQUE INDEX org_domains_verified ON org_domains USING btree (domain) WHERE (verified_at IS NOT NULL);

CREATE UNIQUE INDEX org_keys_current ON org_keys USING btree (org_id) WHERE (retired_at IS NULL);

CREATE INDEX org_keys_retired ON org_keys USING btree (retired_at) WHERE (retired_at IS NOT NULL);

CREATE UNIQUE INDEX org_roles_name ON org_roles USING btree (org_id, lower(name));

CREATE INDEX organizations_deleting ON organizations USING btree (deletion_requested_at) WHERE (deletion_requested_at IS NOT NULL);

CREATE INDEX passkey_ceremonies_expiry ON passkey_ceremonies USING btree (expires_at);

CREATE INDEX passkey_sign_ins_spent_expiry ON passkey_sign_ins_spent USING btree (expires_at);

CREATE INDEX passkeys_user ON passkeys USING btree (user_id);

CREATE INDEX project_members_custom_role ON project_members USING btree (custom_role_id) WHERE (custom_role_id IS NOT NULL);

CREATE INDEX project_members_key ON project_members USING btree (key_id) WHERE (key_id IS NOT NULL);

CREATE INDEX project_members_user ON project_members USING btree (org_id, user_id) WHERE (user_id IS NOT NULL);

CREATE UNIQUE INDEX project_signing_keys_one_active ON project_signing_keys USING btree (project_id) WHERE (state = 'active'::text);

CREATE INDEX project_signing_keys_project_state ON project_signing_keys USING btree (project_id, state, created_at DESC);

CREATE UNIQUE INDEX project_slugs_held ON project_slugs USING btree (org_id, slug) WHERE (freed_at IS NULL);

CREATE INDEX project_visits_project ON project_visits USING btree (project_id);

CREATE INDEX projects_deleted ON projects USING btree (org_id, deleted_at) WHERE (deleted_at IS NOT NULL);

CREATE INDEX projects_slug ON projects USING btree (org_id, slug);

CREATE INDEX replicas_seen ON replicas USING btree (seen_at);

CREATE INDEX saml_replay_expiry ON saml_replay USING btree (expires_at);

CREATE INDEX saved_view_defaults_view ON saved_view_defaults USING btree (view_id);

CREATE UNIQUE INDEX saved_views_name ON saved_views USING btree (org_id, scope, list, owner_id, lower(name));

CREATE INDEX saved_views_shared ON saved_views USING btree (project_id, list) WHERE shared;

CREATE INDEX scim_group_members_user ON scim_group_members USING btree (user_id);

CREATE INDEX scim_tokens_org ON scim_tokens USING btree (org_id);

CREATE INDEX sessions_expiry ON sessions USING btree (expires_at);

CREATE INDEX sessions_user ON sessions USING btree (user_id);

CREATE INDEX share_links_object ON share_links USING btree (object_id);

CREATE INDEX share_links_project ON share_links USING btree (project_id, id DESC);

CREATE INDEX sso_identities_user ON sso_identities USING btree (user_id);

CREATE INDEX sso_logins_expiry ON sso_logins USING btree (expires_at);

CREATE INDEX trust_policies_issuer ON trust_policies USING btree (org_id, issuer) WHERE enabled;

CREATE INDEX trust_policy_environments_environment ON trust_policy_environments USING btree (environment_id);

-- Foreign Keys

ALTER TABLE ONLY api_keys
    ADD CONSTRAINT api_keys_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY api_keys
    ADD CONSTRAINT api_keys_custom_role_fkey FOREIGN KEY (org_id, custom_role_id) REFERENCES org_roles(org_id, id);

ALTER TABLE ONLY api_keys
    ADD CONSTRAINT api_keys_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY api_keys
    ADD CONSTRAINT api_keys_trust_policy_id_fkey FOREIGN KEY (trust_policy_id) REFERENCES trust_policies(id) ON DELETE SET NULL;

ALTER TABLE ONLY email_tokens
    ADD CONSTRAINT email_tokens_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY group_roles
    ADD CONSTRAINT group_roles_custom_role_fkey FOREIGN KEY (org_id, custom_role_id) REFERENCES org_roles(org_id, id);

ALTER TABLE ONLY group_roles
    ADD CONSTRAINT group_roles_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY idempotency_keys
    ADD CONSTRAINT idempotency_keys_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY identities
    ADD CONSTRAINT identities_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY invitation_projects
    ADD CONSTRAINT invitation_projects_custom_role_fkey FOREIGN KEY (org_id, custom_role_id) REFERENCES org_roles(org_id, id);

ALTER TABLE ONLY invitation_projects
    ADD CONSTRAINT invitation_projects_invitation_id_fkey FOREIGN KEY (invitation_id) REFERENCES invitations(id) ON DELETE CASCADE;

ALTER TABLE ONLY invitation_projects
    ADD CONSTRAINT invitation_projects_org_id_project_id_fkey FOREIGN KEY (org_id, project_id) REFERENCES projects(org_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY invitations
    ADD CONSTRAINT invitations_custom_role_fkey FOREIGN KEY (org_id, custom_role_id) REFERENCES org_roles(org_id, id);

ALTER TABLE ONLY invitations
    ADD CONSTRAINT invitations_invited_by_fkey FOREIGN KEY (invited_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY invitations
    ADD CONSTRAINT invitations_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY memberships
    ADD CONSTRAINT memberships_custom_role_fkey FOREIGN KEY (org_id, custom_role_id) REFERENCES org_roles(org_id, id);

ALTER TABLE ONLY memberships
    ADD CONSTRAINT memberships_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY memberships
    ADD CONSTRAINT memberships_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY mfa_challenges
    ADD CONSTRAINT mfa_challenges_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY network_recovery_codes
    ADD CONSTRAINT network_recovery_codes_issued_to_fkey FOREIGN KEY (issued_to) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY network_recovery_codes
    ADD CONSTRAINT network_recovery_codes_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY network_recovery_passes
    ADD CONSTRAINT network_recovery_passes_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY network_recovery_passes
    ADD CONSTRAINT network_recovery_passes_session_id_fkey FOREIGN KEY (session_id) REFERENCES sessions(id) ON DELETE CASCADE;

ALTER TABLE ONLY network_refusals_suppressed
    ADD CONSTRAINT network_refusals_suppressed_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY oauth_codes
    ADD CONSTRAINT oauth_codes_grant_id_fkey FOREIGN KEY (grant_id) REFERENCES oauth_grants(id) ON DELETE CASCADE;

ALTER TABLE ONLY oauth_grant_orgs
    ADD CONSTRAINT oauth_grant_orgs_grant_id_fkey FOREIGN KEY (grant_id) REFERENCES oauth_grants(id) ON DELETE CASCADE;

ALTER TABLE ONLY oauth_grant_orgs
    ADD CONSTRAINT oauth_grant_orgs_org_id_user_id_fkey FOREIGN KEY (org_id, user_id) REFERENCES memberships(org_id, user_id) ON DELETE CASCADE;

ALTER TABLE ONLY oauth_grant_orgs
    ADD CONSTRAINT oauth_grant_orgs_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY oauth_grants
    ADD CONSTRAINT oauth_grants_client_id_fkey FOREIGN KEY (client_id) REFERENCES oauth_clients(id);

ALTER TABLE ONLY oauth_grants
    ADD CONSTRAINT oauth_grants_sso_org_id_fkey FOREIGN KEY (sso_org_id) REFERENCES organizations(id) ON DELETE SET NULL;

ALTER TABLE ONLY oauth_requests
    ADD CONSTRAINT oauth_requests_client_id_fkey FOREIGN KEY (client_id) REFERENCES oauth_clients(id) ON DELETE CASCADE;

ALTER TABLE ONLY oauth_requests
    ADD CONSTRAINT oauth_requests_grant_id_fkey FOREIGN KEY (grant_id) REFERENCES oauth_grants(id) ON DELETE CASCADE;

ALTER TABLE ONLY oauth_tokens
    ADD CONSTRAINT oauth_tokens_grant_id_fkey FOREIGN KEY (grant_id) REFERENCES oauth_grants(id) ON DELETE CASCADE;

ALTER TABLE ONLY org_domains
    ADD CONSTRAINT org_domains_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY org_keys
    ADD CONSTRAINT org_keys_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY org_networks
    ADD CONSTRAINT org_networks_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY org_roles
    ADD CONSTRAINT org_roles_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY passkey_ceremonies
    ADD CONSTRAINT passkey_ceremonies_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY passkeys
    ADD CONSTRAINT passkeys_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY project_members
    ADD CONSTRAINT project_members_custom_role_fkey FOREIGN KEY (org_id, custom_role_id) REFERENCES org_roles(org_id, id);

ALTER TABLE ONLY project_members
    ADD CONSTRAINT project_members_org_id_key_id_fkey FOREIGN KEY (org_id, key_id) REFERENCES api_keys(org_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY project_members
    ADD CONSTRAINT project_members_org_id_project_id_fkey FOREIGN KEY (org_id, project_id) REFERENCES projects(org_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY project_members
    ADD CONSTRAINT project_members_org_id_user_id_fkey FOREIGN KEY (org_id, user_id) REFERENCES memberships(org_id, user_id) ON DELETE CASCADE;

ALTER TABLE ONLY project_signing_keys
    ADD CONSTRAINT project_signing_keys_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY project_signing_keys
    ADD CONSTRAINT project_signing_keys_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY project_slugs
    ADD CONSTRAINT project_slugs_org_id_project_id_fkey FOREIGN KEY (org_id, project_id) REFERENCES projects(org_id, id) ON DELETE CASCADE;

ALTER TABLE ONLY project_visits
    ADD CONSTRAINT project_visits_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY project_visits
    ADD CONSTRAINT project_visits_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY projects
    ADD CONSTRAINT projects_archived_by_key_fkey FOREIGN KEY (archived_by_key) REFERENCES api_keys(id) ON DELETE SET NULL;

ALTER TABLE ONLY projects
    ADD CONSTRAINT projects_archived_by_user_fkey FOREIGN KEY (archived_by_user) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY projects
    ADD CONSTRAINT projects_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY projects
    ADD CONSTRAINT projects_deleted_by_key_fkey FOREIGN KEY (deleted_by_key) REFERENCES api_keys(id) ON DELETE SET NULL;

ALTER TABLE ONLY projects
    ADD CONSTRAINT projects_deleted_by_user_fkey FOREIGN KEY (deleted_by_user) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY projects
    ADD CONSTRAINT projects_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY recovery_codes
    ADD CONSTRAINT recovery_codes_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY saml_replay
    ADD CONSTRAINT saml_replay_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY saml_sp_keys
    ADD CONSTRAINT saml_sp_keys_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY saved_view_defaults
    ADD CONSTRAINT saved_view_defaults_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY saved_view_defaults
    ADD CONSTRAINT saved_view_defaults_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY saved_view_defaults
    ADD CONSTRAINT saved_view_defaults_view_id_fkey FOREIGN KEY (view_id) REFERENCES saved_views(id) ON DELETE CASCADE;

ALTER TABLE ONLY saved_views
    ADD CONSTRAINT saved_views_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY saved_views
    ADD CONSTRAINT saved_views_owner_id_fkey FOREIGN KEY (owner_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY saved_views
    ADD CONSTRAINT saved_views_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY scim_group_members
    ADD CONSTRAINT scim_group_members_group_id_fkey FOREIGN KEY (group_id) REFERENCES scim_groups(id) ON DELETE CASCADE;

ALTER TABLE ONLY scim_group_members
    ADD CONSTRAINT scim_group_members_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY scim_groups
    ADD CONSTRAINT scim_groups_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY scim_tokens
    ADD CONSTRAINT scim_tokens_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY scim_tokens
    ADD CONSTRAINT scim_tokens_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY sessions
    ADD CONSTRAINT sessions_sso_org_id_fkey FOREIGN KEY (sso_org_id) REFERENCES organizations(id) ON DELETE SET NULL;

ALTER TABLE ONLY sessions
    ADD CONSTRAINT sessions_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY setup_dismissals
    ADD CONSTRAINT setup_dismissals_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY setup_dismissals
    ADD CONSTRAINT setup_dismissals_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY share_links
    ADD CONSTRAINT share_links_api_key_id_fkey FOREIGN KEY (api_key_id) REFERENCES api_keys(id) ON DELETE SET NULL;

ALTER TABLE ONLY share_links
    ADD CONSTRAINT share_links_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY share_links
    ADD CONSTRAINT share_links_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY share_links
    ADD CONSTRAINT share_links_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY sso_connections
    ADD CONSTRAINT sso_connections_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY sso_identities
    ADD CONSTRAINT sso_identities_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY sso_identities
    ADD CONSTRAINT sso_identities_user_id_fkey FOREIGN KEY (user_id) REFERENCES users(id) ON DELETE CASCADE;

ALTER TABLE ONLY sso_logins
    ADD CONSTRAINT sso_logins_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY trust_policies
    ADD CONSTRAINT trust_policies_created_by_fkey FOREIGN KEY (created_by) REFERENCES users(id) ON DELETE SET NULL;

ALTER TABLE ONLY trust_policies
    ADD CONSTRAINT trust_policies_org_id_fkey FOREIGN KEY (org_id) REFERENCES organizations(id) ON DELETE CASCADE;

ALTER TABLE ONLY trust_policies
    ADD CONSTRAINT trust_policies_project_id_fkey FOREIGN KEY (project_id) REFERENCES projects(id) ON DELETE CASCADE;

ALTER TABLE ONLY trust_policy_environments
    ADD CONSTRAINT trust_policy_environments_policy_id_fkey FOREIGN KEY (policy_id) REFERENCES trust_policies(id) ON DELETE CASCADE;

-- Seed Data

INSERT INTO oauth_clients (id, kind, name, redirect_uris, grant_types)
VALUES (
    'ferricheck-cli',
    'first_party',
    'ferricheck CLI',
    ARRAY['http://127.0.0.1/callback', 'http://[::1]/callback'],
    ARRAY['authorization_code', 'refresh_token', 'urn:ietf:params:oauth:grant-type:device_code']
)
ON CONFLICT (id) DO NOTHING;

INSERT INTO periodic_work (name, due_at)
VALUES ('maintenance', now())
ON CONFLICT (name) DO NOTHING;

-- Triggers

CREATE TRIGGER oauth_grant_orgs_left_empty AFTER DELETE ON oauth_grant_orgs FOR EACH ROW EXECUTE FUNCTION oauth_grant_left_empty();

CREATE TRIGGER oauth_grants_org_column AFTER INSERT ON oauth_grants FOR EACH ROW EXECUTE FUNCTION oauth_grant_org_column();
