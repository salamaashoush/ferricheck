-- An organization's single sign-on is OpenID Connect or SAML 2.0. A SAML
-- connection keeps its identity provider's metadata as last read (from
-- its URL, or as uploaded), the provider's entity ID out of it, and which
-- of the assertion's attributes carry the address and the name; the
-- address is the NameID when no attribute is named. OpenID Connect's
-- issuer, client and secret are a SAML connection's to leave empty.
ALTER TABLE sso_connections
  ADD COLUMN protocol text NOT NULL DEFAULT 'oidc' CHECK (protocol IN ('oidc', 'saml')),
  ADD COLUMN saml_metadata_url text,
  ADD COLUMN saml_metadata text,
  ADD COLUMN saml_idp_entity_id text,
  ADD COLUMN saml_email_attribute text,
  ADD COLUMN saml_name_attribute text,
  ALTER COLUMN issuer DROP NOT NULL,
  ALTER COLUMN client_id DROP NOT NULL,
  ALTER COLUMN client_secret DROP NOT NULL;
ALTER TABLE sso_connections ADD CONSTRAINT sso_connections_complete CHECK (
  CASE protocol
    WHEN 'oidc' THEN issuer IS NOT NULL AND client_id IS NOT NULL AND client_secret IS NOT NULL
    ELSE saml_metadata IS NOT NULL AND saml_idp_entity_id IS NOT NULL
  END);

-- A SAML sign-in in flight: the AuthnRequest's ID the response must
-- answer, and once the provider posted it, the response itself, which the
-- browser's next request (carrying its cookie) finishes with.
ALTER TABLE sso_logins
  ADD COLUMN saml_request_id text,
  ADD COLUMN saml_response text,
  ADD COLUMN saml_relay_state text,
  ADD COLUMN finish_hash bytea UNIQUE;

-- Each organization's key as a SAML service provider, which signs its
-- AuthnRequests (most identity providers want them signed), made the first
-- time its service provider is asked for. The private key is sealed with
-- the organization's data key; the certificate is in its SP metadata.
CREATE TABLE saml_sp_keys (
  org_id       uuid PRIMARY KEY REFERENCES organizations(id) ON DELETE CASCADE,
  private_key  bytea NOT NULL,
  certificate  text NOT NULL,
  created_at   timestamptz NOT NULL DEFAULT now()
);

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
$$;

-- Identifiers of SAML messages and assertions already accepted, until they
-- would have expired anyway, so none is accepted twice by any replica.
CREATE TABLE saml_replay (
  org_id      uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  kind        text NOT NULL,
  value       text NOT NULL,
  expires_at  timestamptz NOT NULL,
  PRIMARY KEY (org_id, kind, value)
);
CREATE INDEX saml_replay_expiry ON saml_replay (expires_at);
