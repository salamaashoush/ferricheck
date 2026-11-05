-- Which projects a secret store serves ---------------------------------------------

-- A store reads whatever its identity in the customer's Vault or cloud reaches,
-- so a project's secrets may name it only when an organization admin has
-- shared it with that project; a store shared with none serves the
-- organization's own variables alone. The claim asks again, so taking a
-- project off the list stops its runs reading at once. A deleted project
-- keeps its row while it can be restored, and the purge takes it.
CREATE TABLE secret_store_projects (
  store_id   uuid NOT NULL,
  org_id     uuid NOT NULL,
  project_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (store_id, project_id),
  FOREIGN KEY (org_id, store_id) REFERENCES secret_stores (org_id, id) ON DELETE CASCADE,
  FOREIGN KEY (org_id, project_id) REFERENCES projects (org_id, id) ON DELETE CASCADE
);
CREATE INDEX secret_store_projects_project ON secret_store_projects (project_id);

-- The projects whose secrets already read from a store keep doing so.
INSERT INTO secret_store_projects (store_id, org_id, project_id)
SELECT DISTINCT store_id, org_id, project_id FROM variables
WHERE store_id IS NOT NULL AND project_id IS NOT NULL;
