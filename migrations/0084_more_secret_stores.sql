-- GCP Secret Manager, Azure Key Vault and 1Password Connect join Vault and
-- AWS. GCP and Azure trust ferricheck's tokens through workload identity
-- federation; 1Password has none, so its Connect token is kept sealed in
-- credential, as a Vault token is.
ALTER TABLE secret_stores
  DROP CONSTRAINT secret_stores_provider_check,
  ADD CONSTRAINT secret_stores_provider_check CHECK (provider IN ('vault', 'aws', 'gcp', 'azure', 'onepassword'));

-- A store on a private network is reached through one of a project's
-- tunnels, and then only that project's secrets may read from it. The
-- tunnel is kept while a store uses it.
ALTER TABLE secret_stores ADD COLUMN tunnel_id uuid REFERENCES tunnels(id);
CREATE INDEX secret_stores_tunnel ON secret_stores (tunnel_id) WHERE tunnel_id IS NOT NULL;

-- The certificate authority a store's TLS certificate chains to, beside the
-- public ones: a private network's own. Public; nothing secret.
ALTER TABLE secret_stores ADD COLUMN ca_certificate text CHECK (char_length(ca_certificate) <= 65536);
