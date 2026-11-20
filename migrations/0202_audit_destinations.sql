-- Audit destinations ---------------------------------------------------------------

-- Where an organization's audit log is delivered besides webhooks: an
-- S3-compatible bucket (an object an hour, gzipped JSON Lines) or a Splunk
-- HTTP Event Collector (batches, acknowledged). `config` holds what is not
-- secret; `secret` (the bucket's secret access key, the HEC token) is
-- sealed with the organization's data key. The delivery state beside it is
-- the destination's: whichever replica holds its lease delivers for it.
--
-- Removing one marks it deleted and the maintenance loop deletes it an hour
-- on: a transaction writing an audit entry may have read it a moment
-- before, and its queued row must still find the destination it names.
-- Its row is locked FOR NO KEY UPDATE by whatever changes it, never FOR
-- UPDATE, so writing an entry (whose queued rows hold a KEY SHARE lock on
-- each destination) never waits on, nor deadlocks with, a change to one.
CREATE TABLE audit_destinations (
  id                uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id            uuid NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
  name              text NOT NULL CHECK (length(name) BETWEEN 1 AND 80),
  kind              text NOT NULL CHECK (kind IN ('s3', 'splunk')),
  config            jsonb NOT NULL,
  secret            bytea NOT NULL,
  enabled           boolean NOT NULL DEFAULT true,
  created_at        timestamptz NOT NULL DEFAULT now(),
  updated_at        timestamptz NOT NULL DEFAULT now(),
  leased_until      timestamptz,
  next_attempt_at   timestamptz NOT NULL DEFAULT now(),
  attempts          integer NOT NULL DEFAULT 0,
  failing_since     timestamptz,
  last_error        text,
  last_delivered_at timestamptz,
  deleted_at        timestamptz,
  UNIQUE (org_id, id)
);
CREATE UNIQUE INDEX audit_destinations_name ON audit_destinations (org_id, lower(name)) WHERE deleted_at IS NULL;
CREATE INDEX audit_destinations_deleted ON audit_destinations (deleted_at) WHERE deleted_at IS NOT NULL;

-- The outbox: each entry once per destination, queued by the statement that
-- writes the entry, with the entry as delivered. A row is sealed into a
-- batch before anything is sent, so a batch sent again after a crash holds
-- the same entries in the same order, and leaves the outbox when the
-- destination has it.
CREATE TABLE audit_batches (
  id             uuid PRIMARY KEY DEFAULT uuidv7(),
  destination_id uuid NOT NULL REFERENCES audit_destinations (id) ON DELETE CASCADE,
  -- S3: the hour the object holds, its part within the hour and its key.
  hour           timestamptz,
  part           integer,
  object_key     text,
  -- Splunk: the channel the batch was sent on, when, and the
  -- acknowledgement id the collector answered.
  ack_channel    uuid,
  sent_at        timestamptz,
  ack_id         bigint,
  entries        integer NOT NULL,
  created_at     timestamptz NOT NULL DEFAULT now(),
  delivered_at   timestamptz,
  UNIQUE (destination_id, hour, part)
);
CREATE INDEX audit_batches_open ON audit_batches (destination_id, id) WHERE delivered_at IS NULL;
CREATE INDEX audit_batches_delivered ON audit_batches (delivered_at) WHERE delivered_at IS NOT NULL;

CREATE TABLE audit_deliveries (
  destination_id uuid NOT NULL REFERENCES audit_destinations (id) ON DELETE CASCADE,
  entry_id       uuid NOT NULL,
  hour           timestamptz NOT NULL,
  entry          jsonb NOT NULL,
  batch_id       uuid REFERENCES audit_batches (id) ON DELETE CASCADE,
  PRIMARY KEY (destination_id, entry_id)
);
CREATE INDEX audit_deliveries_pending ON audit_deliveries (destination_id, hour, entry_id) WHERE batch_id IS NULL;
CREATE INDEX audit_deliveries_batch ON audit_deliveries (batch_id) WHERE batch_id IS NOT NULL;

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
$$;
