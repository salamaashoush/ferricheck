-- Allow SLO burn-rate notifications to route to the organization's admin-email
-- fallback (channel_id IS NULL AND incident_id IS NULL), matching platform
-- alerts.
ALTER TABLE notifications DROP CONSTRAINT notifications_target,
  ADD CONSTRAINT notifications_target CHECK (
    channel_id IS NOT NULL OR incident_id IS NOT NULL
    OR event IN (
      'location.offline', 'location.recovered', 'runner.outdated',
      'otlp.span', 'otlp.metrics',
      'tunnel.offline', 'tunnel.recovered', 'channel.failing',
      'schedule.left', 'operator.heartbeat',
      'slo.burn_rate.firing', 'slo.burn_rate.resolved'
    ));
