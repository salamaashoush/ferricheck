-- no-transaction
-- Who holds each custom role, for counting and moving its holders. Built
-- concurrently: memberships takes writes while it builds.
CREATE INDEX CONCURRENTLY memberships_custom_role ON memberships (custom_role_id) WHERE custom_role_id IS NOT NULL;
