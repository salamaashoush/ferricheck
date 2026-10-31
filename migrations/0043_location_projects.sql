-- Which projects a location runs ---------------------------------------------------

-- A private location sits inside its organization's network, so the
-- organization may limit it to chosen projects; every project is the default
-- and what a shared location always is. The chosen ones are rows whose
-- foreign keys keep the location and the project in one organization. A
-- deleted project keeps its row while it can be restored, so a restore
-- brings back the grant it had, and the purge takes the row with it.
ALTER TABLE locations
  ADD COLUMN all_projects boolean NOT NULL DEFAULT true,
  ADD CONSTRAINT locations_shared_all_projects CHECK (all_projects OR org_id IS NOT NULL),
  ADD CONSTRAINT locations_org_id_id_key UNIQUE (org_id, id);

CREATE TABLE location_projects (
  location_id uuid NOT NULL,
  org_id      uuid NOT NULL,
  project_id  uuid NOT NULL,
  created_at  timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (location_id, project_id),
  FOREIGN KEY (org_id, location_id) REFERENCES locations (org_id, id) ON DELETE CASCADE,
  FOREIGN KEY (org_id, project_id) REFERENCES projects (org_id, id) ON DELETE CASCADE
);
CREATE INDEX location_projects_project ON location_projects (project_id);

-- Whether the location runs the project's work: one definition for the
-- claim, the sweep of work nothing may run, and every list of locations a
-- project may use.
CREATE FUNCTION location_grants(location uuid, project uuid) RETURNS boolean LANGUAGE sql STABLE AS $$
  SELECT EXISTS (
    SELECT 1 FROM locations l
    WHERE l.id = location
      AND (l.all_projects
           OR EXISTS (SELECT 1 FROM location_projects g WHERE g.location_id = l.id AND g.project_id = project)))
$$;

-- A job's project ------------------------------------------------------------------

-- The claim asks of every due job whether its location runs its project,
-- so the project is a column rather than worked out from the check, suite
-- run, session, draft or payload behind the job. A check's jobs follow it
-- to another project through the foreign key.
ALTER TABLE jobs ADD COLUMN project_id uuid;
UPDATE jobs j SET project_id = job_project(j);
-- Tests from before a test had to name its project go to the organization's
-- first project, as manual incidents from before projects did.
UPDATE jobs j SET project_id = (
  SELECT p.id FROM projects p WHERE p.org_id = j.org_id ORDER BY p.created_at, p.id LIMIT 1)
WHERE j.project_id IS NULL;
DELETE FROM jobs WHERE project_id IS NULL;
UPDATE jobs SET payload = payload - 'projectId' WHERE payload ? 'projectId';

ALTER TABLE jobs
  ALTER COLUMN project_id SET NOT NULL,
  ADD CONSTRAINT jobs_project_fkey FOREIGN KEY (org_id, project_id) REFERENCES projects (org_id, id)
    ON DELETE CASCADE,
  DROP CONSTRAINT jobs_check_id_fkey,
  ADD CONSTRAINT jobs_check_fkey FOREIGN KEY (project_id, check_id) REFERENCES checks (project_id, id)
    ON DELETE CASCADE ON UPDATE CASCADE;
CREATE INDEX jobs_project ON jobs (project_id);

DROP FUNCTION job_project(jobs);
