-- Which projects hold a blob or a manifest ----------------------------------------

-- Blobs and manifests are stored once per organization by their digest, but
-- each project sees only those it uploaded itself (or its jobs did): asking
-- whether a digest is there, or naming a manifest for a run, answers for the
-- caller's project alone, so one project learns nothing of another's files
-- and cannot start a run from another's tree. A project that sends bytes the
-- organization already holds proves it has them and is added here.
CREATE TABLE blob_projects (
  org_id     uuid NOT NULL,
  digest     text NOT NULL,
  project_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (org_id, digest, project_id),
  FOREIGN KEY (org_id, digest) REFERENCES blobs (org_id, digest) ON DELETE CASCADE,
  FOREIGN KEY (org_id, project_id) REFERENCES projects (org_id, id) ON DELETE CASCADE
);
CREATE INDEX blob_projects_project ON blob_projects (project_id);

CREATE TABLE manifest_projects (
  org_id     uuid NOT NULL,
  digest     text NOT NULL,
  project_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (org_id, digest, project_id),
  FOREIGN KEY (org_id, digest) REFERENCES manifests (org_id, digest) ON DELETE CASCADE,
  FOREIGN KEY (org_id, project_id) REFERENCES projects (org_id, id) ON DELETE CASCADE
);
CREATE INDEX manifest_projects_project ON manifest_projects (project_id);

-- What a project already ran keeps working: its suite runs' manifests and
-- listings, and the screenshots its baselines and comparisons hold. Other
-- blobs are uploaded again, once, by the next run or job that needs them.
INSERT INTO manifest_projects (org_id, digest, project_id)
SELECT DISTINCT r.org_id, r.manifest, r.project_id FROM suite_runs r
JOIN manifests m ON m.org_id = r.org_id AND m.digest = r.manifest
ON CONFLICT DO NOTHING;

INSERT INTO blob_projects (org_id, digest, project_id)
SELECT DISTINCT r.org_id, r.listing, r.project_id FROM suite_runs r
JOIN blobs b ON b.org_id = r.org_id AND b.digest = r.listing
ON CONFLICT DO NOTHING;

INSERT INTO blob_projects (org_id, digest, project_id)
SELECT DISTINCT v.org_id, v.digest, v.project_id FROM visual_baselines v
JOIN blobs b ON b.org_id = v.org_id AND b.digest = v.digest
ON CONFLICT DO NOTHING;

INSERT INTO blob_projects (org_id, digest, project_id)
SELECT DISTINCT c.org_id, d.digest, c.project_id
FROM visual_comparisons c
CROSS JOIN LATERAL unnest(ARRAY[c.actual_digest, c.expected_digest, c.diff_digest]) AS d(digest)
JOIN blobs b ON b.org_id = c.org_id AND b.digest = d.digest
ON CONFLICT DO NOTHING;
