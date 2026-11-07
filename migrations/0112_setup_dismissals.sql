-- A person who hid a project's setup guide. Everything else the guide
-- shows is read from what the project holds, so this is all it stores.
CREATE TABLE setup_dismissals (
  user_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  project_id   uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  dismissed_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (user_id, project_id)
);
