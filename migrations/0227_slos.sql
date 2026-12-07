-- Persisted Service Level Objectives (SLOs) with Google SRE multi-window
-- multi-burn-rate alert state tracking.
CREATE TABLE slos (
  id                   uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  org_id               uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id           uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  name                 text NOT NULL,
  description          text NOT NULL DEFAULT '',
  check_ids            uuid[] NOT NULL DEFAULT '{}',
  sli_kind             text NOT NULL CHECK (sli_kind IN ('availability', 'latency_budget')),
  latency_threshold_ms integer CHECK (latency_threshold_ms IS NULL OR latency_threshold_ms > 0),
  target_pct           double precision NOT NULL CHECK (target_pct > 0.0 AND target_pct < 100.0),
  window_days          integer NOT NULL DEFAULT 28 CHECK (window_days BETWEEN 1 AND 90),
  burn_rate_rules      jsonb NOT NULL DEFAULT '[]',
  min_runs_for_alert   integer NOT NULL DEFAULT 20 CHECK (min_runs_for_alert >= 1),
  enabled              boolean NOT NULL DEFAULT true,
  created_at           timestamptz NOT NULL DEFAULT now(),
  updated_at           timestamptz NOT NULL DEFAULT now(),
  CHECK ((sli_kind = 'latency_budget') = (latency_threshold_ms IS NOT NULL))
);

CREATE INDEX slos_project_idx ON slos (project_id, enabled, created_at DESC);

CREATE TABLE slo_alert_states (
  slo_id               uuid NOT NULL REFERENCES slos(id) ON DELETE CASCADE,
  rule_name            text NOT NULL,
  firing               boolean NOT NULL DEFAULT false,
  fired_at             timestamptz,
  resolved_at          timestamptz,
  last_burn_rate_long  double precision,
  last_burn_rate_short double precision,
  updated_at           timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (slo_id, rule_name)
);
