-- An incident attached to another, open one: one outage that tripped
-- several checks is worked, told and written up as the parent, while each
-- attached incident keeps its own lifecycle and stops paging.
ALTER TABLE incidents ADD COLUMN parent_id uuid REFERENCES incidents(id) ON DELETE SET NULL;
CREATE INDEX incidents_parent ON incidents (parent_id) WHERE parent_id IS NOT NULL;
