-- Projects in the path -----------------------------------------------------------

-- A project's slug is the second segment of its pages, beside the
-- organization's own pages, so their names cannot be slugs. A slug that
-- reads as a UUID would be taken for a project's id. Projects holding one
-- of those names move to the name with "-project" after it.
DO $$
DECLARE
  project record;
  candidate text;
  n integer;
BEGIN
  FOR project IN
    SELECT id, org_id, slug FROM projects
    WHERE slug IN ('settings', 'incidents', 'reports', 'status-pages', 'maintenance', 'projects', 'new', 'account',
                   'admin', 'go')
       OR slug ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
  LOOP
    candidate := left(project.slug, 54) || '-project';
    n := 1;
    WHILE EXISTS (SELECT 1 FROM projects WHERE org_id = project.org_id AND slug = candidate) LOOP
      n := n + 1;
      candidate := left(project.slug, 50) || '-project-' || n;
    END LOOP;
    UPDATE projects SET slug = candidate WHERE id = project.id;
  END LOOP;
END $$;

ALTER TABLE projects
  ADD CONSTRAINT projects_slug_reserved CHECK (
    slug NOT IN ('settings', 'incidents', 'reports', 'status-pages', 'maintenance', 'projects', 'new', 'account',
                 'admin', 'go')
    AND slug !~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'),
  ADD COLUMN description text NOT NULL DEFAULT '' CHECK (length(description) <= 500),
  ADD COLUMN created_by uuid REFERENCES users(id) ON DELETE SET NULL,
  ADD COLUMN updated_at timestamptz NOT NULL DEFAULT now();
UPDATE projects SET updated_at = created_at;

-- Incidents ------------------------------------------------------------------------

-- Every incident belongs to a project: its check's, or for one opened by
-- hand the one it was opened in. An incident opened by hand before
-- incidents had a project goes to its organization's oldest project, the
-- one every organization started with.
ALTER TABLE incidents ADD COLUMN project_id uuid;
UPDATE incidents i SET project_id = c.project_id FROM checks c WHERE c.id = i.check_id;
UPDATE incidents i SET project_id = (
  SELECT p.id FROM projects p WHERE p.org_id = i.org_id ORDER BY p.created_at, p.id LIMIT 1)
WHERE i.project_id IS NULL;
DELETE FROM incidents WHERE project_id IS NULL;
ALTER TABLE incidents
  ALTER COLUMN project_id SET NOT NULL,
  ADD CONSTRAINT incidents_project_fkey FOREIGN KEY (org_id, project_id) REFERENCES projects (org_id, id)
    ON DELETE CASCADE;
CREATE INDEX incidents_project ON incidents (project_id, opened_at DESC);

-- Maintenance windows ----------------------------------------------------------------

-- A window belongs to a project, covering that project's checks, or to the
-- organization (no project), covering every project's. It covers every
-- check in its reach, or the checks it names and those carrying any of its
-- tags. Named checks are rows with foreign keys, so deleting a check drops
-- it from its windows rather than leaving an id that no longer saves; a
-- window whose named checks are all gone covers nothing rather than
-- everything.
ALTER TABLE maintenance_windows
  ADD COLUMN project_id uuid,
  ADD COLUMN every_check boolean NOT NULL DEFAULT false,
  ADD CONSTRAINT maintenance_windows_project_fkey FOREIGN KEY (org_id, project_id) REFERENCES projects (org_id, id)
    ON DELETE CASCADE;
UPDATE maintenance_windows SET every_check = cardinality(check_ids) = 0 AND cardinality(tags) = 0;

CREATE TABLE maintenance_window_checks (
  window_id uuid NOT NULL REFERENCES maintenance_windows(id) ON DELETE CASCADE,
  check_id  uuid NOT NULL REFERENCES checks(id) ON DELETE CASCADE,
  PRIMARY KEY (window_id, check_id)
);
CREATE INDEX maintenance_window_checks_check ON maintenance_window_checks (check_id);

INSERT INTO maintenance_window_checks (window_id, check_id)
SELECT w.id, c.id FROM maintenance_windows w JOIN checks c ON c.org_id = w.org_id AND c.id = ANY (w.check_ids);

-- A window naming checks of one project only, and no tags, was that
-- project's maintenance.
UPDATE maintenance_windows w SET project_id = sole.project_id
FROM (
  SELECT m.window_id, min(c.project_id::text)::uuid AS project_id
  FROM maintenance_window_checks m JOIN checks c ON c.id = m.check_id
  GROUP BY m.window_id
  HAVING count(DISTINCT c.project_id) = 1
) sole
WHERE sole.window_id = w.id AND cardinality(w.tags) = 0;

ALTER TABLE maintenance_windows DROP COLUMN check_ids;
CREATE INDEX maintenance_project ON maintenance_windows (project_id, ends_at) WHERE project_id IS NOT NULL;

-- The checks a window names.
CREATE FUNCTION maintenance_check_ids(w maintenance_windows) RETURNS uuid[] LANGUAGE sql STABLE AS $$
  SELECT coalesce(array_agg(m.check_id ORDER BY m.check_id), '{}') FROM maintenance_window_checks m
  WHERE m.window_id = w.id
$$;

-- Whether window `w` covers a check of `in_project` with `in_tags`;
-- `in_check` and `in_tags` are NULL for an incident no check raised, which
-- only a window covering every check silences.
CREATE FUNCTION maintenance_covers(w maintenance_windows, in_project uuid, in_check uuid, in_tags text[])
RETURNS boolean LANGUAGE sql STABLE AS $$
  SELECT (w.project_id IS NULL OR w.project_id = in_project)
     AND (w.every_check
          OR coalesce(w.tags && in_tags, false)
          OR EXISTS (SELECT 1 FROM maintenance_window_checks m WHERE m.window_id = w.id AND m.check_id = in_check))
$$;

-- Audit ------------------------------------------------------------------------------

-- The project an entry is about, if any, so a project's log is its own
-- entries. Like the actor ids, no foreign key: a deleted project's entries
-- stay attributable.
ALTER TABLE audit_log ADD COLUMN project_id uuid;
UPDATE audit_log a SET project_id = p.id
FROM projects p
WHERE p.org_id = a.org_id
  AND (a.data->>'projectId' = p.id::text OR (a.action LIKE 'project.%' AND a.target = p.id::text));
UPDATE audit_log a SET project_id = c.project_id
FROM checks c
WHERE a.project_id IS NULL AND c.org_id = a.org_id AND a.action LIKE 'check.%' AND a.target = c.id::text;
CREATE INDEX audit_log_project ON audit_log (project_id, id DESC) WHERE project_id IS NOT NULL;

-- Jobs -----------------------------------------------------------------------------

-- The project a job's work belongs to: its check's, its suite run's, its
-- session's, its draft's, or for a test the one its payload names.
CREATE FUNCTION job_project(j jobs) RETURNS uuid LANGUAGE sql STABLE AS $$
  SELECT coalesce(
    (SELECT c.project_id FROM checks c WHERE c.id = j.check_id),
    (SELECT r.project_id FROM suite_units u JOIN suite_runs r ON r.id = u.suite_run_id WHERE u.id = j.suite_unit_id),
    (SELECT s.project_id FROM browser_sessions s WHERE s.id = j.browser_session_id),
    (SELECT d.project_id FROM check_drafts d WHERE d.id = j.draft_id),
    (j.payload->>'projectId')::uuid)
$$;
