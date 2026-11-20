-- no-transaction
-- Who holds each custom role, for counting and moving its holders. Built
-- concurrently: project_members takes writes while it builds.
CREATE INDEX CONCURRENTLY project_members_custom_role ON project_members (custom_role_id) WHERE custom_role_id IS NOT NULL;
