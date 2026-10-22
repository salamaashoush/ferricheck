-- A run that passed only because a retry passed after a failed attempt: the
-- target works, but something under the check is unreliable.
ALTER TABLE runs ADD COLUMN flaky boolean NOT NULL DEFAULT false;
ALTER TABLE check_stats_hourly ADD COLUMN flaky integer NOT NULL DEFAULT 0;

-- A mute that says who silenced the check and why, so a quarantined check
-- has an owner rather than being quietly forgotten.
ALTER TABLE checks
  ADD COLUMN muted_by_user uuid REFERENCES users(id) ON DELETE SET NULL,
  ADD COLUMN muted_by_key uuid REFERENCES api_keys(id) ON DELETE SET NULL,
  ADD COLUMN mute_reason text;
