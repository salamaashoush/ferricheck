-- A suite's failed and recovered alerts are their own kind in the delivery
-- log, beside incidents and the alerts about locations and tunnels.
ALTER TABLE notifications DROP COLUMN kind;
ALTER TABLE notifications ADD COLUMN kind text GENERATED ALWAYS AS (
  CASE
    WHEN event = 'test' THEN 'test'
    WHEN event = 'otlp.span' THEN 'span'
    WHEN incident_id IS NOT NULL THEN 'incident'
    WHEN event IN ('suite.failed', 'suite.recovered') THEN 'suite'
    WHEN event IN ('location.offline', 'location.recovered', 'runner.outdated', 'tunnel.offline',
                   'tunnel.recovered', 'channel.failing', 'schedule.left') THEN 'infrastructure'
    ELSE 'event'
  END) STORED;
CREATE INDEX notifications_kind ON notifications (org_id, kind, id DESC);

-- The web push (VAPID) signing key, made once and sealed under the operator
-- keys, so rotating them re-seals it rather than changing it: every
-- browser subscribed to the old key keeps receiving pages.
CREATE TABLE web_push_keys (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  private_key bytea NOT NULL,
  created_at  timestamptz NOT NULL DEFAULT now()
);
