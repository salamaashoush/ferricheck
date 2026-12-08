-- Inbound change-event webhook sources, project incident correlation settings
-- (reopen cooldown & automatic grouping window), and server-side test failure
-- fingerprinting for cross-run clustering and auto-triage carry-over.

SET LOCAL lock_timeout = '5s';

-- Configured inbound webhook sources for zero-config change-event ingestion.
CREATE TABLE IF NOT EXISTS change_event_sources (
  id                uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id            uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id        uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  name              text NOT NULL,
  provider          text NOT NULL CHECK (provider IN (
                      'github', 'gitlab', 'vercel', 'argocd', 'launchdarkly', 'generic'
                    )),
  secret_ciphertext bytea NOT NULL,
  environment       text,
  enabled           boolean NOT NULL DEFAULT true,
  created_at        timestamptz NOT NULL DEFAULT now(),
  last_received_at  timestamptz
);

CREATE INDEX IF NOT EXISTS change_event_sources_project_idx
  ON change_event_sources (project_id, created_at DESC);

-- Project-level incident flapping cooldown and automatic cascading-outage
-- grouping window (in seconds; 0 disables each feature).
ALTER TABLE projects
  ADD COLUMN IF NOT EXISTS reopen_cooldown_seconds integer NOT NULL DEFAULT 300;
ALTER TABLE projects
  ADD COLUMN IF NOT EXISTS incident_grouping_window_seconds integer NOT NULL DEFAULT 300;

-- Normalized server-side error fingerprint for cross-run failure clustering
-- and automatic triage carry-over.
ALTER TABLE test_results
  ADD COLUMN IF NOT EXISTS error_fingerprint text;
