-- A location or a runner can be paused: it stays connected and takes no new
-- work. A location is deleted softly: the row stays, hidden from every list
-- and picker, so reports, suite runs and sessions that ran there still name
-- it, and its slug is free for a new location.
ALTER TABLE locations
  ADD COLUMN paused_at timestamptz,
  ADD COLUMN deleted_at timestamptz;

DROP INDEX locations_slug;
CREATE UNIQUE INDEX locations_slug ON locations (coalesce(org_id, '00000000-0000-0000-0000-000000000000'::uuid), slug)
  WHERE deleted_at IS NULL;

ALTER TABLE runners ADD COLUMN paused_at timestamptz;

-- History that outlives its location. Locations are never hard-deleted
-- now, so these references no longer cascade: a stray DELETE fails rather
-- than erasing reports. They are checked at commit, because deleting an
-- organization reaches these rows by a second path (its checks, suites and
-- sessions) that a check at the end of the statement would race.
ALTER TABLE check_stats_hourly DROP CONSTRAINT check_stats_hourly_location_id_fkey,
  ADD CONSTRAINT check_stats_hourly_location_id_fkey FOREIGN KEY (location_id) REFERENCES locations(id)
    DEFERRABLE INITIALLY DEFERRED NOT VALID;
ALTER TABLE check_stats_hourly VALIDATE CONSTRAINT check_stats_hourly_location_id_fkey;
ALTER TABLE suite_runs DROP CONSTRAINT suite_runs_location_id_fkey,
  ADD CONSTRAINT suite_runs_location_id_fkey FOREIGN KEY (location_id) REFERENCES locations(id)
    DEFERRABLE INITIALLY DEFERRED NOT VALID;
ALTER TABLE suite_runs VALIDATE CONSTRAINT suite_runs_location_id_fkey;
ALTER TABLE browser_sessions DROP CONSTRAINT recordings_location_id_fkey,
  ADD CONSTRAINT browser_sessions_location_id_fkey FOREIGN KEY (location_id) REFERENCES locations(id)
    DEFERRABLE INITIALLY DEFERRED NOT VALID;
ALTER TABLE browser_sessions VALIDATE CONSTRAINT browser_sessions_location_id_fkey;

-- Each stretch a runner was connected: opened by the first claim or
-- heartbeat after silence, closed by the location health loop once it has
-- been silent for two minutes (at the time it was last heard from).
CREATE TABLE runner_connections (
  id              uuid PRIMARY KEY DEFAULT uuidv7(),
  runner_id       uuid NOT NULL REFERENCES runners(id) ON DELETE CASCADE,
  connected_at    timestamptz NOT NULL DEFAULT now(),
  disconnected_at timestamptz,
  version         text
);
CREATE INDEX runner_connections_runner ON runner_connections (runner_id, connected_at DESC);
CREATE UNIQUE INDEX runner_connections_open ON runner_connections (runner_id) WHERE disconnected_at IS NULL;

INSERT INTO runner_connections (runner_id, connected_at, version)
SELECT id, last_seen_at, version FROM runners
WHERE revoked_at IS NULL AND last_seen_at > now() - interval '2 minutes';

-- The runs a runner ran, for its page.
CREATE INDEX runs_runner ON runs (runner_id, id DESC) WHERE runner_id IS NOT NULL;
