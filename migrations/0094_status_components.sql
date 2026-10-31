-- A status page component is a name customers understand, shown in a
-- group, following any number of checks (none for something no check
-- watches, several for one service checked several ways).
CREATE TABLE status_components (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  page_id     uuid NOT NULL REFERENCES status_pages(id) ON DELETE CASCADE,
  name        text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
  description text NOT NULL DEFAULT '',
  group_name  text NOT NULL DEFAULT '',
  position    integer NOT NULL,
  created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX status_components_page ON status_components (page_id, position);

-- Deleting a check a component shows is refused by the API; the cascade is
-- for a deleted project, whose impact preview lists the pages it leaves.
CREATE TABLE status_component_checks (
  component_id uuid NOT NULL REFERENCES status_components(id) ON DELETE CASCADE,
  check_id     uuid NOT NULL REFERENCES checks(id) ON DELETE CASCADE,
  PRIMARY KEY (component_id, check_id)
);
CREATE INDEX status_component_checks_check ON status_component_checks (check_id);

INSERT INTO status_components (id, page_id, name, group_name, position)
SELECT id, page_id, name, group_name, position FROM status_page_components;
INSERT INTO status_component_checks (component_id, check_id)
SELECT id, check_id FROM status_page_components;

DROP TABLE status_page_components;
