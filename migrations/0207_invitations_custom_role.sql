-- no-transaction
-- Who holds each custom role, for counting and moving its holders. Built
-- concurrently: invitations takes writes while it builds.
CREATE INDEX CONCURRENTLY invitations_custom_role ON invitations (custom_role_id) WHERE custom_role_id IS NOT NULL;
