-- When a runner last changed what it says it can do (its kinds, browsers,
-- labels, isolation), not its free slots. Work no runner at a location can
-- run is settled only once the grace has passed since this as well as
-- since the work fell due, so a runner that restarted, or whose browser
-- failed to launch once, is not taken at its first word.
ALTER TABLE runners ADD COLUMN capabilities_changed_at timestamptz;
