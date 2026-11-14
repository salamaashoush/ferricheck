-- contract: no release has shipped. A deployment built before this one must
-- stop its replicas before migrating: they add to usage_daily as they
-- record each run.

-- Runs a day and browser time now come from usage_hourly, which the meter
-- fills from each job once, so recording a run no longer writes a counter
-- of its own.
DROP TABLE usage_daily;
