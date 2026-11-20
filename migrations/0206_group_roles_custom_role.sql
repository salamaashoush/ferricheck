-- no-transaction
-- Who holds each custom role, for counting and moving its holders. Built
-- concurrently: group_roles takes writes while it builds.
CREATE INDEX CONCURRENTLY group_roles_custom_role ON group_roles (custom_role_id) WHERE custom_role_id IS NOT NULL;
