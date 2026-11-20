-- The keys and checks 0200, 0201 and 0203 added NOT VALID, validated apart
-- from adding them: validation scans each table under SHARE UPDATE
-- EXCLUSIVE, which lets reads and writes go on, where adding them valid
-- would have scanned under ACCESS EXCLUSIVE.
SET LOCAL lock_timeout = '5s';
ALTER TABLE memberships VALIDATE CONSTRAINT memberships_custom_role_fkey;
ALTER TABLE memberships VALIDATE CONSTRAINT memberships_custom_role_base;
ALTER TABLE group_roles VALIDATE CONSTRAINT group_roles_custom_role_fkey;
ALTER TABLE group_roles VALIDATE CONSTRAINT group_roles_custom_role_base;
ALTER TABLE invitations VALIDATE CONSTRAINT invitations_custom_role_fkey;
ALTER TABLE invitations VALIDATE CONSTRAINT invitations_custom_role_base;
ALTER TABLE api_keys VALIDATE CONSTRAINT api_keys_custom_role_fkey;
ALTER TABLE api_keys VALIDATE CONSTRAINT api_keys_custom_role_base;
ALTER TABLE project_members VALIDATE CONSTRAINT project_members_custom_role_fkey;
ALTER TABLE project_members VALIDATE CONSTRAINT project_members_custom_role_base;
ALTER TABLE invitation_projects VALIDATE CONSTRAINT invitation_projects_custom_role_fkey;
ALTER TABLE invitation_projects VALIDATE CONSTRAINT invitation_projects_custom_role_base;
ALTER TABLE mail_outbox VALIDATE CONSTRAINT mail_outbox_kind_check;
ALTER TABLE organizations VALIDATE CONSTRAINT organizations_slug_reserved;
ALTER TABLE sessions VALIDATE CONSTRAINT sessions_method_check;
ALTER TABLE audit_log VALIDATE CONSTRAINT audit_log_auth_method_check;
