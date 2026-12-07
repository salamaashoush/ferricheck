-- Organization-level OTLP v2 export controls (metrics & step-level child spans)
-- and outbox support for 'otlp.metrics' deliveries.
ALTER TABLE org_observability
  ADD COLUMN otlp_export_metrics boolean NOT NULL DEFAULT false,
  ADD COLUMN otlp_export_step_spans boolean NOT NULL DEFAULT true;

ALTER TABLE notifications DROP CONSTRAINT notifications_target,
  ADD CONSTRAINT notifications_target CHECK (
    channel_id IS NOT NULL OR incident_id IS NOT NULL
    OR event IN (
      'location.offline', 'location.recovered', 'runner.outdated',
      'otlp.span', 'otlp.metrics',
      'tunnel.offline', 'tunnel.recovered', 'channel.failing',
      'schedule.left', 'operator.heartbeat'
    ));
