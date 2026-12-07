-- Deployment, release, configuration, and feature-flag change events correlated
-- with synthetic monitoring timelines and incident triage.
CREATE TABLE change_events (
  id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  org_id      uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id  uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  kind        text NOT NULL DEFAULT 'deploy' CHECK (kind IN ('deploy', 'config', 'feature_flag', 'incident', 'other')),
  title       text NOT NULL,
  version     text,
  environment text,
  commit_sha  text,
  url         text,
  source      text NOT NULL DEFAULT 'api',
  metadata    jsonb NOT NULL DEFAULT '{}',
  occurred_at timestamptz NOT NULL DEFAULT now(),
  created_at  timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX change_events_project_occurred_idx
  ON change_events (project_id, occurred_at DESC);
