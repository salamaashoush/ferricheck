-- Organization sections ---------------------------------------------------------

-- Every section of a project also has an organization page beside the
-- projects (/acme/checks lists every project's checks), so those names join
-- the reserved ones a slug cannot take. A project holding one moves to the
-- name with "-project" after it, as 0039 did; an alias holding one is
-- dropped, since its links now open the organization's page.
DO $$
DECLARE
  project record;
  candidate text;
  n integer;
BEGIN
  FOR project IN
    SELECT id, org_id, slug FROM projects
    WHERE slug IN ('checks', 'runs', 'suites', 'sessions', 'drafts', 'tunnels', 'locations')
  LOOP
    candidate := project.slug || '-project';
    n := 1;
    WHILE EXISTS (SELECT 1 FROM projects WHERE org_id = project.org_id AND slug = candidate)
       OR EXISTS (SELECT 1 FROM project_slugs WHERE org_id = project.org_id AND slug = candidate)
    LOOP
      n := n + 1;
      candidate := project.slug || '-project-' || n;
    END LOOP;
    UPDATE projects SET slug = candidate WHERE id = project.id;
    UPDATE project_slugs SET slug = candidate WHERE project_id = project.id AND slug = project.slug;
  END LOOP;
END $$;

DELETE FROM project_slugs
WHERE slug IN ('checks', 'runs', 'suites', 'sessions', 'drafts', 'tunnels', 'locations');

ALTER TABLE projects DROP CONSTRAINT projects_slug_reserved;
ALTER TABLE projects
  ADD CONSTRAINT projects_slug_reserved CHECK (
    slug NOT IN ('settings', 'incidents', 'reports', 'status-pages', 'maintenance', 'projects', 'new', 'account',
                 'admin', 'go', 'checks', 'runs', 'suites', 'sessions', 'drafts', 'tunnels', 'locations')
    AND slug !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$');

ALTER TABLE project_slugs DROP CONSTRAINT project_slugs_slug_check;
ALTER TABLE project_slugs
  ADD CONSTRAINT project_slugs_slug_check CHECK (
    slug ~ '^[a-z0-9][a-z0-9-]{0,62}$'
    AND slug NOT IN ('settings', 'incidents', 'reports', 'status-pages', 'maintenance', 'projects', 'new', 'account',
                     'admin', 'go', 'checks', 'runs', 'suites', 'sessions', 'drafts', 'tunnels', 'locations')
    AND slug !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$');
