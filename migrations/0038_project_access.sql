-- One access model -------------------------------------------------------------

-- A principal (a person's membership, an identity-provider group, an API
-- key) has an organization role and any number of project memberships. Its
-- role in a project is the highest of: admin for an organization owner or
-- admin; the project's default access, capped by the organization role
-- (member: no cap, viewer: viewer at most, guest: nothing); and every
-- membership it holds directly or through a group.

ALTER TABLE memberships DROP CONSTRAINT memberships_role_check;
ALTER TABLE memberships
  ADD CONSTRAINT memberships_role_check CHECK (role IN ('owner', 'admin', 'member', 'viewer', 'guest'));
ALTER TABLE invitations DROP CONSTRAINT invitations_role_check;
ALTER TABLE invitations
  ADD CONSTRAINT invitations_role_check CHECK (role IN ('admin', 'member', 'viewer', 'guest'));
ALTER TABLE api_keys DROP CONSTRAINT api_keys_role_check;
ALTER TABLE api_keys
  ADD CONSTRAINT api_keys_role_check CHECK (role IN ('admin', 'member', 'viewer', 'guest'));
ALTER TABLE group_roles DROP CONSTRAINT group_roles_role_check;
ALTER TABLE group_roles
  ADD CONSTRAINT group_roles_role_check CHECK (role IN ('admin', 'member', 'viewer', 'guest'));
ALTER TABLE sso_connections DROP CONSTRAINT sso_connections_default_role_check;
ALTER TABLE sso_connections
  ADD CONSTRAINT sso_connections_default_role_check CHECK (default_role IN ('admin', 'member', 'viewer', 'guest'));

-- What everyone in the organization gets in the project unless given more.
-- 'member' keeps what every unrestricted member had before.
ALTER TABLE projects
  ADD COLUMN default_access text NOT NULL DEFAULT 'member'
    CHECK (default_access IN ('none', 'viewer', 'member', 'admin'));

-- Whether members may create projects; admins always may.
ALTER TABLE organizations ADD COLUMN members_create_projects boolean NOT NULL DEFAULT true;

-- Lets a membership naming a key prove the key is in its organization.
ALTER TABLE api_keys ADD CONSTRAINT api_keys_org_id_id_key UNIQUE (org_id, id);

-- Exactly one principal per row. A group is named as the provider names it
-- (the groups claim's value or the SCIM group's display name), so a
-- membership can exist before anyone in the group signs in.
CREATE TABLE project_members (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id     uuid NOT NULL,
  project_id uuid NOT NULL,
  user_id    uuid,
  group_name text CHECK (length(group_name) BETWEEN 1 AND 256),
  key_id     uuid,
  role       text NOT NULL CHECK (role IN ('admin', 'member', 'viewer')),
  created_at timestamptz NOT NULL DEFAULT now(),
  CHECK (num_nonnulls(user_id, group_name, key_id) = 1),
  FOREIGN KEY (org_id, project_id) REFERENCES projects (org_id, id) ON DELETE CASCADE,
  FOREIGN KEY (org_id, user_id) REFERENCES memberships (org_id, user_id) ON DELETE CASCADE,
  FOREIGN KEY (org_id, key_id) REFERENCES api_keys (org_id, id) ON DELETE CASCADE,
  UNIQUE (project_id, user_id),
  UNIQUE (project_id, group_name),
  UNIQUE (project_id, key_id)
);
CREATE INDEX project_members_user ON project_members (org_id, user_id) WHERE user_id IS NOT NULL;
CREATE INDEX project_members_key ON project_members (key_id) WHERE key_id IS NOT NULL;

-- The projects an invitation makes the invitee a member of when accepted.
CREATE TABLE invitation_projects (
  invitation_id uuid NOT NULL REFERENCES invitations(id) ON DELETE CASCADE,
  org_id        uuid NOT NULL,
  project_id    uuid NOT NULL,
  role          text NOT NULL CHECK (role IN ('admin', 'member', 'viewer')),
  PRIMARY KEY (invitation_id, project_id),
  FOREIGN KEY (org_id, project_id) REFERENCES projects (org_id, id) ON DELETE CASCADE
);

-- Today's data, into the one model ---------------------------------------------

-- A restricted member becomes a guest holding the memberships it had.
ALTER TABLE memberships DROP CONSTRAINT memberships_restricted_role;
INSERT INTO project_members (org_id, project_id, user_id, role)
SELECT org_id, project_id, user_id, role FROM member_projects;
UPDATE memberships SET role = 'guest' WHERE restricted;

-- A key limited to projects becomes a guest key holding its role in each.
-- An id whose project was deleted matched nothing and is dropped. A token
-- exchanged under a trust policy takes its project from the policy on
-- every request, so it becomes a guest with no rows.
INSERT INTO project_members (org_id, project_id, key_id, role)
SELECT k.org_id, p.id, k.id, k.role
FROM api_keys k JOIN projects p ON p.org_id = k.org_id AND p.id = ANY (k.project_ids)
WHERE k.project_ids IS NOT NULL AND k.trust_policy_id IS NULL;
UPDATE api_keys SET role = 'guest' WHERE project_ids IS NOT NULL OR trust_policy_id IS NOT NULL;

-- A group's role in a project becomes the group's membership there.
INSERT INTO project_members (org_id, project_id, group_name, role)
SELECT org_id, project_id, group_name, role FROM group_roles WHERE project_id IS NOT NULL;
DELETE FROM group_roles WHERE project_id IS NOT NULL;

DROP TABLE member_projects;
ALTER TABLE memberships DROP COLUMN restricted;
ALTER TABLE api_keys DROP COLUMN project_ids;
DROP INDEX group_roles_unique;
ALTER TABLE group_roles DROP COLUMN project_id;
CREATE UNIQUE INDEX group_roles_unique ON group_roles (org_id, group_name);
