-- What the team learned from an incident: one document per incident,
-- drafted, reviewed and completed, and a shorter public text it may
-- publish on the incident's status reports.
CREATE TABLE incident_postmortems (
  incident_id  uuid PRIMARY KEY REFERENCES incidents(id) ON DELETE CASCADE,
  body         text NOT NULL,
  state        text NOT NULL DEFAULT 'draft' CHECK (state IN ('draft', 'in_review', 'completed')),
  public_body  text NOT NULL DEFAULT '',
  author_id    uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at   timestamptz NOT NULL DEFAULT now(),
  updated_at   timestamptz NOT NULL DEFAULT now(),
  completed_at timestamptz,
  CHECK ((state = 'completed') = (completed_at IS NOT NULL))
);

-- What the team will change because of it, owned and dated, open until
-- done or decided against.
CREATE TABLE incident_follow_ups (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  incident_id uuid NOT NULL REFERENCES incidents(id) ON DELETE CASCADE,
  title       text NOT NULL CHECK (length(title) BETWEEN 1 AND 200),
  owner_id    uuid REFERENCES users(id) ON DELETE SET NULL,
  due_on      date,
  state       text NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'done', 'wont_do')),
  link        text,
  created_at  timestamptz NOT NULL DEFAULT now(),
  closed_at   timestamptz,
  CHECK ((state = 'open') = (closed_at IS NULL))
);
CREATE INDEX incident_follow_ups_incident ON incident_follow_ups (incident_id, id);
CREATE INDEX incident_follow_ups_open ON incident_follow_ups (due_on) WHERE state = 'open';

-- Timeline events marked as key, which the postmortem lists.
ALTER TABLE incident_events ADD COLUMN key boolean NOT NULL DEFAULT false;

-- The public postmortem a report shows once the team publishes it.
ALTER TABLE status_reports
  ADD COLUMN postmortem text NOT NULL DEFAULT '',
  ADD COLUMN postmortem_at timestamptz;

-- Subscribers may be told a postmortem was published.
ALTER TABLE status_deliveries
  ADD COLUMN report_id uuid REFERENCES status_reports(id) ON DELETE CASCADE,
  DROP CONSTRAINT status_deliveries_kind_check,
  ADD CONSTRAINT status_deliveries_kind_check CHECK (kind IN ('confirm', 'update', 'postmortem')),
  DROP CONSTRAINT status_deliveries_check,
  ADD CONSTRAINT status_deliveries_check CHECK (
    (kind = 'update') = (update_id IS NOT NULL) AND (kind = 'postmortem') = (report_id IS NOT NULL));
