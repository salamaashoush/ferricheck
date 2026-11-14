-- How soon a notification must go, most urgent first: a page (an incident
-- opened, escalated or repeated, a location or tunnel gone, a suite
-- failed, a channel failing, a schedule left uncovered) or a test someone
-- waits on; then an acknowledgement and the operator's heartbeat; then a
-- recovery notice; then the rest (webhook events, the audit stream, run
-- spans).
CREATE FUNCTION notification_urgency(event text) RETURNS smallint
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT CASE
    WHEN event IN ('opened', 'escalated', 'reminder', 'test', 'location.offline', 'tunnel.offline',
                   'suite.failed', 'channel.failing', 'schedule.left', 'runner.outdated') THEN 0
    WHEN event IN ('acknowledged', 'operator.heartbeat') THEN 1
    WHEN event = 'resolved' OR event LIKE '%.recovered' THEN 2
    ELSE 3
  END::smallint
$$;
