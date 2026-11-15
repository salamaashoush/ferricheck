-- A saved view: one of the lists that filter (checks, runs, incidents,
-- suite runs, sessions) as someone set it up, its filters, sort and
-- columns kept as the list's own URL state. A view is its owner's alone,
-- or shared with the project it was saved in; an organization-level
-- list's views are their owner's.
CREATE TABLE saved_views (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id      uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id  uuid REFERENCES projects(id) ON DELETE CASCADE,
  list        text NOT NULL CHECK (list IN ('checks', 'runs', 'incidents', 'suite_runs', 'sessions')),
  name        text NOT NULL CHECK (length(name) BETWEEN 1 AND 80),
  owner_id    uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  shared      boolean NOT NULL DEFAULT false,
  state       jsonb NOT NULL DEFAULT '{}',
  created_at  timestamptz NOT NULL DEFAULT now(),
  updated_at  timestamptz NOT NULL DEFAULT now(),
  scope       uuid GENERATED ALWAYS AS (coalesce(project_id, '00000000-0000-0000-0000-000000000000'::uuid)) STORED,
  CHECK (NOT shared OR project_id IS NOT NULL)
);
CREATE UNIQUE INDEX saved_views_name ON saved_views (org_id, scope, list, owner_id, lower(name));
CREATE INDEX saved_views_shared ON saved_views (project_id, list) WHERE shared;

-- The view a person's list opens on when its address names none, per
-- list and per project (or the organization's own list).
CREATE TABLE saved_view_defaults (
  user_id     uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  org_id      uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  scope       uuid NOT NULL,
  list        text NOT NULL,
  view_id     uuid NOT NULL REFERENCES saved_views(id) ON DELETE CASCADE,
  PRIMARY KEY (user_id, org_id, scope, list)
);
CREATE INDEX saved_view_defaults_view ON saved_view_defaults (view_id);
