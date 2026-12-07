-- Per-project RFC 9421 Web Bot Auth Ed25519 signing keys with active/retiring/revoked rotation.
CREATE TABLE project_signing_keys (
  id                    uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  org_id                uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id            uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  key_id                text NOT NULL,
  algorithm             text NOT NULL DEFAULT 'ed25519' CHECK (algorithm IN ('ed25519')),
  public_key_jwk        jsonb NOT NULL,
  private_key_encrypted bytea NOT NULL,
  state                 text NOT NULL DEFAULT 'active' CHECK (state IN ('active', 'retiring', 'revoked')),
  created_at            timestamptz NOT NULL DEFAULT now(),
  expires_at            timestamptz,
  revoked_at            timestamptz,
  UNIQUE (project_id, key_id)
);

CREATE UNIQUE INDEX project_signing_keys_one_active
  ON project_signing_keys (project_id)
  WHERE state = 'active';

CREATE INDEX project_signing_keys_project_state
  ON project_signing_keys (project_id, state, created_at DESC);
