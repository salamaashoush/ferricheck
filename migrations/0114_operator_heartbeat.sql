-- The operator's heartbeat (FERRICHECK_OPERATOR_HEARTBEAT_URL) rides the
-- notification outbox like an alert, but has no channel: the URL it goes
-- to is the operator's setting, not an organization's.
ALTER TABLE notifications DROP CONSTRAINT notifications_target,
  ADD CONSTRAINT notifications_target CHECK (
    channel_id IS NOT NULL OR incident_id IS NOT NULL
    OR event IN ('location.offline', 'location.recovered', 'runner.outdated', 'otlp.span',
                 'tunnel.offline', 'tunnel.recovered', 'channel.failing', 'schedule.left',
                 'operator.heartbeat'));
