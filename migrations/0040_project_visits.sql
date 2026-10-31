-- When each person last opened each project, so the project switcher's
-- Recent list follows them from one browser or device to the next.
CREATE TABLE project_visits (
  user_id    uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  visited_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (user_id, project_id)
);
CREATE INDEX project_visits_project ON project_visits (project_id);
