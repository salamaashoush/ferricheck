-- Per-organization BYOK AI provider configuration (Anthropic, OpenAI-compatible,
-- Amazon Bedrock). Credentials are envelope-encrypted under the organization's
-- data key with purpose `ai_provider`, and rotated automatically alongside all
-- other org-sealed columns.

CREATE TABLE org_ai_config (
  org_id                uuid PRIMARY KEY REFERENCES organizations(id) ON DELETE CASCADE,
  provider              text NOT NULL CHECK (provider IN ('anthropic', 'openai', 'bedrock')),
  auth_mode             text NOT NULL DEFAULT 'api_key' CHECK (auth_mode IN ('none', 'api_key', 'bearer', 'sigv4')),
  model                 text,
  agent_model           text,
  triage_model          text,
  base_url              text,
  aws_region            text,
  credentials_encrypted bytea,
  credential_hint       text,
  updated_at            timestamptz NOT NULL DEFAULT now(),
  CHECK (
    (provider = 'anthropic' AND auth_mode = 'api_key')
    OR (provider = 'openai' AND auth_mode IN ('api_key', 'none'))
    OR (provider = 'bedrock' AND auth_mode IN ('bearer', 'sigv4'))
  ),
  CHECK (
    (auth_mode = 'none' AND credentials_encrypted IS NULL)
    OR (auth_mode <> 'none' AND credentials_encrypted IS NOT NULL)
  )
);

-- Every column an organization's data key seals, as engine/encryption.rs
-- lists them.
CREATE OR REPLACE FUNCTION org_key_uses(key uuid) RETURNS bigint LANGUAGE sql STABLE AS $$
  SELECT (SELECT count(*) FROM variables WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM variable_versions WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM browser_files WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM alert_channels WHERE substring(config FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM org_observability WHERE substring(otlp_headers FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM sso_connections WHERE substring(client_secret FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM secret_stores WHERE substring(credential FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM status_subscribers WHERE substring(webhook_url FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM status_subscribers WHERE substring(webhook_secret FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM status_subscribers WHERE substring(token_sealed FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM browser_session_secrets WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM browser_profiles WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM saml_sp_keys WHERE substring(private_key FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM organizations WHERE substring(anthropic_key FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM audit_destinations WHERE substring(secret FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM org_ai_config WHERE substring(credentials_encrypted FROM 2 FOR 16) = uuid_send(key))
$$;
