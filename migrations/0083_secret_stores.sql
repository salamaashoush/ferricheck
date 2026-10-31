-- Secrets kept in a customer's own store ------------------------------------------

-- A store an organization's secrets can reference: HashiCorp Vault (KV v2)
-- or AWS Secrets Manager. ferricheck signs a short-lived token for it as an
-- OpenID Connect issuer (issuer_keys), which the store's trust setup
-- accepts, so no long-lived credential is kept; a Vault token may be kept
-- instead, sealed. Values are fetched when a job that reads one is claimed
-- and are never written here.
CREATE TABLE secret_stores (
  id             uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id         uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  name           text NOT NULL CHECK (name ~ '^[a-z0-9][a-z0-9_-]{0,62}$'),
  provider       text NOT NULL CHECK (provider IN ('vault', 'aws')),
  -- Where and how to reach it; nothing secret.
  config         jsonb NOT NULL,
  -- A Vault token, sealed under the organization's data key, when the
  -- store does not trust ferricheck's tokens.
  credential     bytea,
  cache_seconds  integer NOT NULL DEFAULT 300 CHECK (cache_seconds BETWEEN 0 AND 3600),
  last_fetch_at  timestamptz,
  last_error     text,
  last_error_at  timestamptz,
  created_by     uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at     timestamptz NOT NULL DEFAULT now(),
  updated_at     timestamptz NOT NULL DEFAULT now(),
  UNIQUE (org_id, name),
  UNIQUE (org_id, id)
);

-- A secret variable holds its value sealed, or names a store and where in
-- it the value is.
ALTER TABLE variables
  ADD COLUMN store_id uuid,
  ADD COLUMN reference text CHECK (char_length(reference) BETWEEN 1 AND 512),
  ADD CONSTRAINT variables_store_fkey FOREIGN KEY (org_id, store_id) REFERENCES secret_stores (org_id, id),
  DROP CONSTRAINT variables_holds_its_kind,
  ADD CONSTRAINT variables_holds_its_kind CHECK (
    (kind = 'plain' AND value IS NOT NULL AND ciphertext IS NULL AND store_id IS NULL AND reference IS NULL)
    OR (kind = 'secret' AND value IS NULL AND (
      (ciphertext IS NOT NULL AND store_id IS NULL AND reference IS NULL)
      OR (ciphertext IS NULL AND store_id IS NOT NULL AND reference IS NOT NULL))));
CREATE INDEX variables_store ON variables (store_id) WHERE store_id IS NOT NULL;

ALTER TABLE variable_versions
  ADD COLUMN store_id uuid REFERENCES secret_stores(id) ON DELETE SET NULL,
  ADD COLUMN reference text;

-- The keys ferricheck signs store tokens with, as an OpenID Connect issuer
-- at its public URL. The private key is sealed under the operator key; the
-- public one is published at /.well-known/jwks.json.
CREATE TABLE issuer_keys (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  private_key bytea NOT NULL,
  public_jwk  jsonb NOT NULL,
  created_at  timestamptz NOT NULL DEFAULT now()
);

CREATE OR REPLACE FUNCTION org_key_uses(key uuid) RETURNS bigint LANGUAGE sql STABLE AS $$
  SELECT (SELECT count(*) FROM variables WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM variable_versions WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM browser_files WHERE substring(ciphertext FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM alert_channels WHERE substring(config FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM org_observability WHERE substring(otlp_headers FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM sso_connections WHERE substring(client_secret FROM 2 FOR 16) = uuid_send(key))
       + (SELECT count(*) FROM secret_stores WHERE substring(credential FROM 2 FOR 16) = uuid_send(key))
$$;
