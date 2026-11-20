-- Custom roles ---------------------------------------------------------------

-- Altering tables that hold rows takes ACCESS EXCLUSIVE for a moment; a
-- transaction holding them open makes this migration fail after five
-- seconds rather than queue every writer behind it. Run it again later.
SET LOCAL lock_timeout = '5s';

-- A role an organization defines: a name, a description, the built-in role
-- it reads as (viewer: every project open to members, guest: only those it
-- is given) and the organization and project actions it may take beyond
-- reading. Wherever a built-in role is assigned, a custom one may be: the
-- assignment keeps the role's base in its `role` column, so any code that
-- reads only that column sees no more than a viewer or a guest, and names
-- the role in `custom_role_id`. The actions are read on every request.
CREATE TABLE org_roles (
  id              uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id          uuid NOT NULL REFERENCES organizations (id) ON DELETE CASCADE,
  name            text NOT NULL CHECK (length(name) BETWEEN 1 AND 80),
  description     text NOT NULL DEFAULT '' CHECK (length(description) <= 500),
  base            text NOT NULL CHECK (base IN ('viewer', 'guest')),
  org_actions     text[] NOT NULL DEFAULT '{}',
  project_actions text[] NOT NULL DEFAULT '{}',
  created_at      timestamptz NOT NULL DEFAULT now(),
  updated_at      timestamptz NOT NULL DEFAULT now(),
  UNIQUE (org_id, id)
);
CREATE UNIQUE INDEX org_roles_name ON org_roles (org_id, lower(name));

-- A role in use cannot be deleted: every assignment names it through a key
-- that refuses the delete, so deleting one means moving its holders first.
-- The keys and checks go on tables that hold rows already, so each is added
-- NOT VALID (a moment's lock, no scan) and validated in 0204, and their
-- indexes are built concurrently in 0205 to 0210.
ALTER TABLE memberships ADD COLUMN custom_role_id uuid;
ALTER TABLE memberships
  ADD CONSTRAINT memberships_custom_role_fkey FOREIGN KEY (org_id, custom_role_id) REFERENCES org_roles (org_id, id) NOT VALID,
  ADD CONSTRAINT memberships_custom_role_base CHECK (custom_role_id IS NULL OR role IN ('viewer', 'guest')) NOT VALID;

ALTER TABLE group_roles ADD COLUMN custom_role_id uuid;
ALTER TABLE group_roles
  ADD CONSTRAINT group_roles_custom_role_fkey FOREIGN KEY (org_id, custom_role_id) REFERENCES org_roles (org_id, id) NOT VALID,
  ADD CONSTRAINT group_roles_custom_role_base CHECK (custom_role_id IS NULL OR role IN ('viewer', 'guest')) NOT VALID;

ALTER TABLE invitations ADD COLUMN custom_role_id uuid;
ALTER TABLE invitations
  ADD CONSTRAINT invitations_custom_role_fkey FOREIGN KEY (org_id, custom_role_id) REFERENCES org_roles (org_id, id) NOT VALID,
  ADD CONSTRAINT invitations_custom_role_base CHECK (custom_role_id IS NULL OR role IN ('viewer', 'guest')) NOT VALID;

ALTER TABLE api_keys ADD COLUMN custom_role_id uuid;
ALTER TABLE api_keys
  ADD CONSTRAINT api_keys_custom_role_fkey FOREIGN KEY (org_id, custom_role_id) REFERENCES org_roles (org_id, id) NOT VALID,
  ADD CONSTRAINT api_keys_custom_role_base CHECK (custom_role_id IS NULL OR role IN ('viewer', 'guest')) NOT VALID;

-- In a project a custom role reaches it as a viewer and adds its project
-- actions there.
ALTER TABLE project_members ADD COLUMN custom_role_id uuid;
ALTER TABLE project_members
  ADD CONSTRAINT project_members_custom_role_fkey FOREIGN KEY (org_id, custom_role_id) REFERENCES org_roles (org_id, id) NOT VALID,
  ADD CONSTRAINT project_members_custom_role_base CHECK (custom_role_id IS NULL OR role = 'viewer') NOT VALID;

ALTER TABLE invitation_projects ADD COLUMN custom_role_id uuid;
ALTER TABLE invitation_projects
  ADD CONSTRAINT invitation_projects_custom_role_fkey FOREIGN KEY (org_id, custom_role_id) REFERENCES org_roles (org_id, id) NOT VALID,
  ADD CONSTRAINT invitation_projects_custom_role_base CHECK (custom_role_id IS NULL OR role = 'viewer') NOT VALID;
