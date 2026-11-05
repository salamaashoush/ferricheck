-- Values typed into secret fields while recording, which the recording's
-- spec reads from process.env instead. Each is sealed with the
-- organization's data key and goes with its session, once a check is made
-- from it, or when it is discarded; no API returns one. `field` and `host`
-- say where it was typed: the field's label and the page's host.
CREATE TABLE browser_session_secrets (
  session_id  uuid NOT NULL REFERENCES browser_sessions(id) ON DELETE CASCADE,
  name        text NOT NULL,
  ciphertext  bytea NOT NULL,
  field       text,
  host        text,
  created_at  timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (session_id, name)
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
$$;
