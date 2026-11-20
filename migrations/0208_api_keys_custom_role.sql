-- no-transaction
-- Who holds each custom role, for counting and moving its holders. Built
-- concurrently: api_keys takes writes while it builds.
CREATE INDEX CONCURRENTLY api_keys_custom_role ON api_keys (custom_role_id) WHERE custom_role_id IS NOT NULL;
