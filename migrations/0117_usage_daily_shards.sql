-- Recording a run adds to the day's usage and holds the row until it
-- commits, so with one row per organization and day every recording of an
-- organization waited on the one before it. Each check and location adds
-- to one of 16 rows instead, and maintenance folds past days back into
-- shard 0.
ALTER TABLE usage_daily ADD COLUMN shard smallint NOT NULL DEFAULT 0 CHECK (shard BETWEEN 0 AND 15);
ALTER TABLE usage_daily DROP CONSTRAINT usage_daily_pkey, ADD PRIMARY KEY (org_id, day, shard);
