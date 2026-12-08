-- Interactive visual ignore regions (draw-to-mask) stored in native image pixel
-- coordinates per project, test, snapshot name, and browser.
SET LOCAL lock_timeout = '5s';

CREATE TABLE IF NOT EXISTS visual_masks (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id     uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  test_id    uuid NOT NULL REFERENCES tests(id) ON DELETE CASCADE,
  name       text NOT NULL,
  browser    text NOT NULL,
  regions    jsonb NOT NULL DEFAULT '[]'::jsonb,
  updated_by uuid REFERENCES users(id) ON DELETE SET NULL,
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE (project_id, test_id, name, browser)
);

CREATE INDEX IF NOT EXISTS visual_masks_project_test_idx
  ON visual_masks (project_id, test_id);
