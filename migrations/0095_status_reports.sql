-- Status reports replace notices: the public account of one outage or one
-- maintenance on one page, told as a stream of updates that are never
-- overwritten, naming the components it affects and the incidents behind it.
CREATE TABLE status_reports (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  page_id      uuid NOT NULL REFERENCES status_pages(id) ON DELETE CASCADE,
  kind         text NOT NULL CHECK (kind IN ('incident', 'maintenance')),
  title        text NOT NULL CHECK (length(title) BETWEEN 1 AND 200),
  state        text NOT NULL CHECK (state IN ('investigating', 'identified', 'monitoring', 'resolved',
                                               'scheduled', 'in_progress', 'completed')),
  -- Written by a component's automation and waiting for a person to publish
  -- it; nobody outside the organization sees a draft.
  draft        boolean NOT NULL DEFAULT false,
  -- Opened by automation and not yet touched by a person, so automation may
  -- still resolve it.
  automatic    boolean NOT NULL DEFAULT false,
  starts_at    timestamptz,
  ends_at      timestamptz,
  created_by   uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at   timestamptz NOT NULL DEFAULT now(),
  updated_at   timestamptz NOT NULL DEFAULT now(),
  published_at timestamptz,
  resolved_at  timestamptz,
  CHECK ((kind = 'incident') = (state IN ('investigating', 'identified', 'monitoring', 'resolved'))),
  CHECK (draft = (published_at IS NULL))
);
CREATE INDEX status_reports_page ON status_reports (page_id, id DESC);
CREATE INDEX status_reports_open ON status_reports (page_id) WHERE resolved_at IS NULL;

CREATE TABLE status_report_updates (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  report_id  uuid NOT NULL REFERENCES status_reports(id) ON DELETE CASCADE,
  state      text NOT NULL,
  message    text NOT NULL,
  -- The affected components and their impact when the update was posted:
  -- [{ "componentId", "name", "impact" }].
  impacts    jsonb NOT NULL DEFAULT '[]',
  author_id  uuid REFERENCES users(id) ON DELETE SET NULL,
  -- Whether subscribers were told.
  notify     boolean NOT NULL DEFAULT true,
  created_at timestamptz NOT NULL DEFAULT now(),
  edited_at  timestamptz
);
CREATE INDEX status_report_updates_report ON status_report_updates (report_id, id);

-- What an open report says each component suffers now.
CREATE TABLE status_report_components (
  report_id    uuid NOT NULL REFERENCES status_reports(id) ON DELETE CASCADE,
  component_id uuid NOT NULL REFERENCES status_components(id) ON DELETE CASCADE,
  impact       text NOT NULL CHECK (impact IN ('degraded', 'partial_outage', 'major_outage', 'maintenance')),
  PRIMARY KEY (report_id, component_id)
);
CREATE INDEX status_report_components_component ON status_report_components (component_id);

CREATE TABLE status_report_incidents (
  report_id   uuid NOT NULL REFERENCES status_reports(id) ON DELETE CASCADE,
  incident_id uuid NOT NULL REFERENCES incidents(id) ON DELETE CASCADE,
  PRIMARY KEY (report_id, incident_id)
);
CREATE INDEX status_report_incidents_incident ON status_report_incidents (incident_id);

-- How long each component suffered each impact of a published report: the
-- public uptime bars and percentages are computed from these, and an admin
-- corrects them when a report was posted late or closed early.
CREATE TABLE status_component_phases (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  component_id uuid NOT NULL REFERENCES status_components(id) ON DELETE CASCADE,
  report_id    uuid NOT NULL REFERENCES status_reports(id) ON DELETE CASCADE,
  impact       text NOT NULL CHECK (impact IN ('degraded', 'partial_outage', 'major_outage', 'maintenance')),
  started_at   timestamptz NOT NULL,
  ended_at     timestamptz,
  CHECK (ended_at IS NULL OR ended_at >= started_at)
);
CREATE INDEX status_component_phases_component ON status_component_phases (component_id, started_at);
CREATE UNIQUE INDEX status_component_phases_open ON status_component_phases (component_id, report_id) WHERE ended_at IS NULL;

-- What a component does when one of its checks opens an incident: nothing,
-- draft a report for a person to publish, or publish one; with the impact
-- it claims, the first and last messages, whether subscribers hear, and how
-- long after a report resolved a new failure reopens it instead.
ALTER TABLE status_components
  ADD COLUMN automation text NOT NULL DEFAULT 'draft' CHECK (automation IN ('off', 'draft', 'publish')),
  ADD COLUMN automation_impact text NOT NULL DEFAULT 'partial_outage'
    CHECK (automation_impact IN ('degraded', 'partial_outage', 'major_outage')),
  ADD COLUMN cooldown_minutes integer NOT NULL DEFAULT 30 CHECK (cooldown_minutes BETWEEN 0 AND 1440),
  ADD COLUMN first_message text NOT NULL DEFAULT '',
  ADD COLUMN last_message text NOT NULL DEFAULT '',
  ADD COLUMN automation_notify boolean NOT NULL DEFAULT true;

-- A component following checks turned red on its own before; it keeps
-- telling customers, now through a report that says so.
UPDATE status_components sc SET automation = 'publish', automation_impact = 'major_outage'
WHERE EXISTS (SELECT 1 FROM status_component_checks cc WHERE cc.component_id = sc.id);

-- Each notice becomes a report with the notice's text as its one update.
INSERT INTO status_reports (id, page_id, kind, title, state, created_at, updated_at, published_at, resolved_at)
SELECT n.id, n.page_id,
       CASE WHEN n.status = 'scheduled' THEN 'maintenance' ELSE 'incident' END,
       n.title, n.status, n.created_at, n.updated_at, n.created_at,
       CASE WHEN n.status = 'resolved' THEN coalesce(n.resolved_at, n.updated_at) END
FROM status_page_notices n;
INSERT INTO status_report_updates (report_id, state, message, notify, created_at)
SELECT n.id, n.status, CASE WHEN n.body = '' THEN n.title ELSE n.body END, false, n.updated_at
FROM status_page_notices n;
DROP TABLE status_page_notices;
