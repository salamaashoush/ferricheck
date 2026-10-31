-- What a project owns of its alerting, and what it inherits ---------------------

-- A route or a window belongs to a project, covering that project's checks,
-- or to the organization (no project), covering every project's. Either
-- covers every check in its reach or those carrying any of its tags; only
-- a project's names checks, since a check is one project's business. Its
-- checks are therefore that project's, which the foreign keys hold.
CREATE UNIQUE INDEX checks_in_project ON checks (project_id, id);

-- Alert routes ---------------------------------------------------------------------

-- A route for one check was the organization's; it becomes the check's
-- project's, which is where it is edited now.
ALTER TABLE alert_routes DROP CONSTRAINT alert_routes_check, DROP CONSTRAINT alert_routes_scope;
UPDATE alert_routes r SET project_id = c.project_id FROM checks c WHERE c.id = r.check_id;

ALTER TABLE alert_routes
  DROP CONSTRAINT alert_routes_project_id_fkey,
  DROP CONSTRAINT alert_routes_check_id_fkey,
  ADD CONSTRAINT alert_routes_project_fkey FOREIGN KEY (org_id, project_id) REFERENCES projects (org_id, id)
    ON DELETE CASCADE,
  ADD CONSTRAINT alert_routes_check_fkey FOREIGN KEY (project_id, check_id) REFERENCES checks (project_id, id)
    ON DELETE CASCADE,
  ADD CONSTRAINT alert_routes_check_scope CHECK (check_id IS NULL OR (project_id IS NOT NULL AND cardinality(tags) = 0)),
  -- Set on a route a deploy file declares, which the next deploy updates
  -- or removes; like a check's, unique in its project.
  ADD COLUMN key text CHECK (key ~ '^[a-z0-9][a-z0-9_-]{0,62}$'),
  ADD CONSTRAINT alert_routes_key_in_project CHECK (key IS NULL OR project_id IS NOT NULL),
  ADD COLUMN created_at timestamptz NOT NULL DEFAULT now();
UPDATE alert_routes SET created_at = uuid_extract_timestamp(id);
CREATE UNIQUE INDEX alert_routes_key ON alert_routes (project_id, key) WHERE key IS NOT NULL;
CREATE INDEX alert_routes_project ON alert_routes (project_id) WHERE project_id IS NOT NULL;

-- Maintenance windows -------------------------------------------------------------

-- An organization window naming checks splits: the checks of each project
-- it names go to a window of that project with the same times, and the
-- organization's keeps its tags. One that named only checks is replaced
-- by its projects' copies.
CREATE TEMPORARY TABLE window_split ON COMMIT DROP AS
SELECT w.id AS window_id, c.project_id, uuidv7() AS copy_id
FROM maintenance_windows w
JOIN maintenance_window_checks m ON m.window_id = w.id
JOIN checks c ON c.id = m.check_id
WHERE w.project_id IS NULL
GROUP BY w.id, c.project_id;

INSERT INTO maintenance_windows (id, org_id, project_id, name, starts_at, ends_at, every_check, tags, recurrence,
                                 timezone, created_at)
SELECT s.copy_id, w.org_id, s.project_id, w.name, w.starts_at, w.ends_at, false, '{}', w.recurrence, w.timezone,
       w.created_at
FROM window_split s JOIN maintenance_windows w ON w.id = s.window_id;

UPDATE maintenance_window_checks m SET window_id = s.copy_id
FROM window_split s, checks c
WHERE s.window_id = m.window_id AND c.id = m.check_id AND c.project_id = s.project_id;

DELETE FROM maintenance_windows w
WHERE w.id IN (SELECT window_id FROM window_split) AND cardinality(w.tags) = 0;

-- A named check carries its window's project, so the foreign keys keep it
-- in that project: an organization window can name none, and moving a
-- check to another project must take it out of this one's windows first.
ALTER TABLE maintenance_window_checks ADD COLUMN project_id uuid;
UPDATE maintenance_window_checks m SET project_id = w.project_id FROM maintenance_windows w WHERE w.id = m.window_id;
DELETE FROM maintenance_window_checks m USING checks c
WHERE c.id = m.check_id AND c.project_id IS DISTINCT FROM m.project_id;
CREATE UNIQUE INDEX maintenance_windows_in_project ON maintenance_windows (id, project_id);
ALTER TABLE maintenance_window_checks
  ALTER COLUMN project_id SET NOT NULL,
  DROP CONSTRAINT maintenance_window_checks_window_id_fkey,
  DROP CONSTRAINT maintenance_window_checks_check_id_fkey,
  ADD CONSTRAINT maintenance_window_checks_window_fkey FOREIGN KEY (window_id, project_id)
    REFERENCES maintenance_windows (id, project_id) ON DELETE CASCADE,
  ADD CONSTRAINT maintenance_window_checks_check_fkey FOREIGN KEY (project_id, check_id)
    REFERENCES checks (project_id, id) ON DELETE CASCADE;

ALTER TABLE maintenance_windows
  ADD COLUMN key text CHECK (key ~ '^[a-z0-9][a-z0-9_-]{0,62}$'),
  ADD CONSTRAINT maintenance_windows_key_in_project CHECK (key IS NULL OR project_id IS NOT NULL);
CREATE UNIQUE INDEX maintenance_windows_key ON maintenance_windows (project_id, key) WHERE key IS NOT NULL;

-- Audit ------------------------------------------------------------------------------

-- Entries written about a project from an organization path since 0039
-- (a project's creation, a route for a project) named it only in their data.
UPDATE audit_log a SET project_id = p.id
FROM projects p
WHERE a.project_id IS NULL AND p.org_id = a.org_id AND a.data->>'projectId' = p.id::text;
