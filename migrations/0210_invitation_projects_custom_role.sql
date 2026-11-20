-- no-transaction
-- Who holds each custom role, for counting and moving its holders. Built
-- concurrently: invitation_projects takes writes while it builds.
CREATE INDEX CONCURRENTLY invitation_projects_custom_role ON invitation_projects (custom_role_id) WHERE custom_role_id IS NOT NULL;
