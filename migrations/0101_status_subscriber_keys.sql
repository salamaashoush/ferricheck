-- Status page subscribers' webhook URLs, signing secrets and manage tokens
-- are sealed with their organization's data key, so a retired key is kept
-- until they move off it too.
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
$$;
