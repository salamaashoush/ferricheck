-- The outbox is also the delivery log. What a row is about, for filtering:
-- an incident's alert, an alert about the organization's own
-- infrastructure, a test, a webhook event, or a run's span.
ALTER TABLE notifications ADD COLUMN kind text GENERATED ALWAYS AS (
  CASE
    WHEN event = 'test' THEN 'test'
    WHEN event = 'otlp.span' THEN 'span'
    WHEN incident_id IS NOT NULL THEN 'incident'
    WHEN event IN ('location.offline', 'location.recovered', 'runner.outdated', 'tunnel.offline',
                   'tunnel.recovered', 'channel.failing') THEN 'infrastructure'
    ELSE 'event'
  END) STORED;
CREATE INDEX notifications_kind ON notifications (org_id, kind, id DESC);
CREATE INDEX notifications_incident ON notifications (incident_id, id) WHERE incident_id IS NOT NULL;

-- A delivery that was never attempted because nothing should receive it
-- (its channel was switched off) is not sent rather than sent.
ALTER TABLE notifications DROP CONSTRAINT notifications_status_check,
  ADD CONSTRAINT notifications_status_check CHECK (status IN ('pending', 'sent', 'failed', 'not_sent'));
UPDATE notifications SET status = 'not_sent' WHERE status = 'sent' AND response_excerpt LIKE 'not sent:%';

-- What was sent, as the receiver saw it, without credentials: kept from the
-- first attempt so the log shows the request beside each answer.
ALTER TABLE notifications ADD COLUMN request jsonb;

-- Every attempt and what the far end answered; the row keeps the latest.
CREATE TABLE notification_attempts (
  notification_id uuid NOT NULL REFERENCES notifications(id) ON DELETE CASCADE,
  attempt         smallint NOT NULL,
  attempted_at    timestamptz NOT NULL DEFAULT now(),
  response_status smallint,
  latency_ms      integer,
  response_excerpt text,
  error           text,
  PRIMARY KEY (notification_id, attempt)
);
INSERT INTO notification_attempts (notification_id, attempt, attempted_at, response_status, latency_ms,
                                   response_excerpt, error)
SELECT id, attempts, attempted_at, response_status, latency_ms, response_excerpt, last_error
FROM notifications WHERE attempted_at IS NOT NULL AND attempts > 0;

-- Since when a channel's deliveries have been failing: set when a delivery
-- gives up, cleared by the next one that arrives. Admins hear once when it
-- is set.
ALTER TABLE alert_channels ADD COLUMN failing_since timestamptz;
UPDATE alert_channels c SET failing_since = f.at
FROM (SELECT DISTINCT ON (channel_id) channel_id, status, coalesce(attempted_at, created_at) AS at
      FROM notifications WHERE channel_id IS NOT NULL AND status IN ('sent', 'failed')
      ORDER BY channel_id, id DESC) f
WHERE f.channel_id = c.id AND f.status = 'failed';

ALTER TABLE notifications DROP CONSTRAINT notifications_target,
  ADD CONSTRAINT notifications_target CHECK (
    channel_id IS NOT NULL OR event IN ('location.offline', 'location.recovered', 'runner.outdated', 'otlp.span',
                                        'tunnel.offline', 'tunnel.recovered', 'channel.failing'));
