-- Archive and delete -------------------------------------------------------------

-- An archived project keeps everything and runs nothing: its pages read
-- only, its checks paused. A deleted one leaves every list and URL at once
-- and is purged 30 days later unless restored. Who did either is the
-- person or the key, as a muted check names its muter.
ALTER TABLE projects
  ADD COLUMN archived_at timestamptz,
  ADD COLUMN archived_by_user uuid REFERENCES users(id) ON DELETE SET NULL,
  ADD COLUMN archived_by_key uuid REFERENCES api_keys(id) ON DELETE SET NULL,
  ADD COLUMN deleted_at timestamptz,
  ADD COLUMN deleted_by_user uuid REFERENCES users(id) ON DELETE SET NULL,
  ADD COLUMN deleted_by_key uuid REFERENCES api_keys(id) ON DELETE SET NULL;
CREATE INDEX projects_deleted ON projects (org_id, deleted_at) WHERE deleted_at IS NOT NULL;

-- A check archiving or deleting its project paused, so bringing the
-- project back resumes exactly those and leaves the ones paused by hand.
ALTER TABLE checks ADD COLUMN paused_with_project boolean NOT NULL DEFAULT false;
CREATE INDEX checks_paused_with_project ON checks (project_id) WHERE paused_with_project;

-- Slugs --------------------------------------------------------------------------

-- Every slug a project answers to: its own (the one projects.slug names)
-- and the ones it had before, kept as aliases so links, deploy files and
-- CI jobs naming them still reach it until an admin releases them. One
-- index holds slugs and aliases unique together. A deleted project's are
-- freed for others to take, and those still free come back if it is
-- restored.
CREATE TABLE project_slugs (
  org_id      uuid NOT NULL,
  project_id  uuid NOT NULL,
  slug        text NOT NULL CHECK (
    slug ~ '^[a-z0-9][a-z0-9-]{0,62}$'
    AND slug NOT IN ('settings', 'incidents', 'reports', 'status-pages', 'maintenance', 'projects', 'new', 'account',
                     'admin', 'go')
    AND slug !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'),
  created_at  timestamptz NOT NULL DEFAULT now(),
  -- When the project moved to another slug, which made this one an alias.
  replaced_at timestamptz,
  freed_at    timestamptz,
  PRIMARY KEY (project_id, slug),
  FOREIGN KEY (org_id, project_id) REFERENCES projects (org_id, id) ON DELETE CASCADE
);
CREATE UNIQUE INDEX project_slugs_held ON project_slugs (org_id, slug) WHERE freed_at IS NULL;

INSERT INTO project_slugs (org_id, project_id, slug, created_at)
SELECT org_id, id, slug, created_at FROM projects;

-- project_slugs_held keeps slugs unique now, and a deleted project keeps
-- the slug it would come back under.
ALTER TABLE projects DROP CONSTRAINT projects_org_id_slug_key;
CREATE INDEX projects_slug ON projects (org_id, slug);
