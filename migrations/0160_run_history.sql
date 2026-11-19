-- A run's full row is kept for the detail term (FERRICHECK_RUN_DETAIL_DAYS,
-- 30 days by default); a check's history beyond it is the hourly rollups,
-- kept for the organization's run retention. A run that failed, and the runs
-- either side of a change of status, keep their full row for the retention.

-- A passing run kept beyond the detail term: the last run before a change
-- of status at its location and the first run after it. Failures are kept
-- by their status.
ALTER TABLE runs ADD COLUMN keep boolean NOT NULL DEFAULT false;

-- The runs a partition keeps once it is past the detail term. Built on each
-- partition created from now on; partitions from before are read whole when
-- they are compacted, once.
CREATE INDEX runs_kept ON ONLY runs (id) WHERE keep OR status IN ('failed', 'error') OR flaky;

-- Runs check_stats_hourly does not count: an attempt a retry judged, and a
-- run the platform could not run. With it, every recorded run is counted.
CREATE TABLE check_unjudged_hourly (
  check_id     uuid NOT NULL REFERENCES checks(id) ON DELETE CASCADE,
  location_id  uuid NOT NULL REFERENCES locations(id) DEFERRABLE INITIALLY DEFERRED,
  hour         timestamptz NOT NULL,
  runs         integer NOT NULL,
  duration_sum bigint NOT NULL,
  PRIMARY KEY (check_id, hour, location_id)
);

-- A performance check's Web Vitals per hour: how many runs reported each
-- and their sum, so an hour's mean is exact.
CREATE TABLE check_vitals_hourly (
  check_id       uuid NOT NULL REFERENCES checks(id) ON DELETE CASCADE,
  location_id    uuid NOT NULL REFERENCES locations(id) DEFERRABLE INITIALLY DEFERRED,
  hour           timestamptz NOT NULL,
  samples        integer NOT NULL,
  lcp_samples    integer NOT NULL,
  lcp_sum        double precision NOT NULL,
  fcp_samples    integer NOT NULL,
  fcp_sum        double precision NOT NULL,
  cls_samples    integer NOT NULL,
  cls_sum        double precision NOT NULL,
  ttfb_samples   integer NOT NULL,
  ttfb_sum       double precision NOT NULL,
  load_samples   integer NOT NULL,
  load_sum       double precision NOT NULL,
  requests_sum   bigint NOT NULL,
  transfer_sum   bigint NOT NULL,
  PRIMARY KEY (check_id, hour, location_id)
);

-- Every hourly rollup of a check, as the data export writes them.
CREATE VIEW check_history_export AS
  SELECT check_id, 'run_hour' AS kind, to_jsonb(h) AS hour FROM check_stats_hourly h
  UNION ALL SELECT check_id, 'unjudged_run_hour', to_jsonb(u) FROM check_unjudged_hourly u
  UNION ALL SELECT check_id, 'vitals_hour', to_jsonb(v) FROM check_vitals_hourly v
  UNION ALL SELECT check_id, 'metric_hour', to_jsonb(m) FROM check_metrics_hourly m;

-- Runs recorded before this release wrote neither rollup above and marked
-- no change of status. The backfill fills both for every check's runs
-- started before `legacy_before`, which leaves time for replicas of the
-- release before to stop, once those hours can take no more runs; until
-- it completes nothing past the detail term is dropped and readers count
-- the runs themselves.
CREATE TABLE run_history (
  only_row      boolean PRIMARY KEY DEFAULT true CHECK (only_row),
  legacy_before timestamptz NOT NULL,
  -- The check being backfilled, in id order, and where its next week of
  -- runs starts.
  backfill_check uuid,
  backfill_from  timestamptz,
  -- The last run backfilled at each of the check's locations, which the
  -- next week's first run is compared with.
  backfill_seed  jsonb NOT NULL DEFAULT '[]',
  completed_at   timestamptz
);
INSERT INTO run_history (legacy_before, completed_at)
SELECT date_trunc('hour', now()) + interval '6 hours',
       CASE WHEN EXISTS (SELECT 1 FROM runs) THEN NULL ELSE now() END;

-- Completes the rollups of the runs started in [from_at, to_at), of one
-- check or of every check, where they count fewer runs than the runs
-- themselves: runs recorded before these rollups existed, or by a replica
-- of the release before while a deploy rolls out. Called only for hours no
-- run can still arrive in. A rollup counting more than the rows left (runs
-- an organization's retention deleted) is left alone. Returns how many
-- rollups it completed.
CREATE FUNCTION complete_run_rollups(only_check uuid, from_at timestamptz, to_at timestamptz) RETURNS integer
LANGUAGE plpgsql AS $$
DECLARE
  unjudged integer;
  vitals integer;
  scope text;
BEGIN
  -- Planned for each call: one check's runs are read through its index,
  -- every check's through the ids of the hours asked for.
  scope := CASE WHEN only_check IS NULL THEN 'true' ELSE 'r.check_id = $3' END;
  EXECUTE format($q$
  WITH raw AS (
    SELECT r.check_id, r.location_id, date_trunc('hour', r.started_at) AS hour,
           count(*)::integer AS runs, sum(r.duration_ms)::bigint AS duration_sum
    FROM runs r
    -- A run's id is taken when it is recorded, after it started, give or
    -- take a runner's clock.
    WHERE r.id >= uuid_floor($1 - interval '1 day') AND r.id < uuid_floor($2 + interval '1 day')
      AND r.started_at >= $1 AND r.started_at < $2 AND r.location_id IS NOT NULL
      AND %s
    GROUP BY 1, 2, 3
  ), short AS (
    SELECT raw.check_id, raw.location_id, raw.hour, raw.runs - coalesce(s.runs, 0) AS runs,
           raw.duration_sum - coalesce(s.duration_sum, 0) AS duration_sum
    FROM raw
    LEFT JOIN check_stats_hourly s
      ON s.check_id = raw.check_id AND s.location_id = raw.location_id AND s.hour = raw.hour
    LEFT JOIN check_unjudged_hourly u
      ON u.check_id = raw.check_id AND u.location_id = raw.location_id AND u.hour = raw.hour
    WHERE raw.runs > coalesce(s.runs, 0) + coalesce(u.runs, 0)
      AND EXISTS (SELECT 1 FROM checks c WHERE c.id = raw.check_id)
  )
  INSERT INTO check_unjudged_hourly (check_id, location_id, hour, runs, duration_sum)
  SELECT check_id, location_id, hour, runs, duration_sum FROM short
  ON CONFLICT (check_id, hour, location_id) DO UPDATE SET
    runs = EXCLUDED.runs, duration_sum = EXCLUDED.duration_sum
  $q$, scope) USING from_at, to_at, only_check;
  GET DIAGNOSTICS unjudged = ROW_COUNT;

  EXECUTE format($q$
  WITH raw AS (
    SELECT r.check_id, r.location_id, date_trunc('hour', r.started_at) AS hour, count(*)::integer AS samples,
           count(v.lcp)::integer AS lcp_samples, coalesce(sum(v.lcp), 0) AS lcp_sum,
           count(v.fcp)::integer AS fcp_samples, coalesce(sum(v.fcp), 0) AS fcp_sum,
           count(v.cls)::integer AS cls_samples, coalesce(sum(v.cls), 0) AS cls_sum,
           count(v.ttfb)::integer AS ttfb_samples, coalesce(sum(v.ttfb), 0) AS ttfb_sum,
           count(v.load)::integer AS load_samples, coalesce(sum(v.load), 0) AS load_sum,
           coalesce(sum(v.requests), 0)::bigint AS requests_sum, coalesce(sum(v.transfer), 0)::bigint AS transfer_sum
    FROM runs r
    CROSS JOIN LATERAL (
      SELECT (r.detail->'webVitals'->>'lcpMs')::float8 AS lcp, (r.detail->'webVitals'->>'fcpMs')::float8 AS fcp,
             (r.detail->'webVitals'->>'cls')::float8 AS cls, (r.detail->'webVitals'->>'ttfbMs')::float8 AS ttfb,
             (r.detail->'webVitals'->>'loadMs')::float8 AS load,
             coalesce((r.detail->'webVitals'->>'requests')::bigint, 0) AS requests,
             coalesce((r.detail->'webVitals'->>'transferBytes')::bigint, 0) AS transfer
    ) v
    WHERE r.id >= uuid_floor($1 - interval '1 day') AND r.id < uuid_floor($2 + interval '1 day')
      AND r.started_at >= $1 AND r.started_at < $2 AND r.location_id IS NOT NULL
      AND %s
      AND jsonb_typeof(r.detail->'webVitals') = 'object'
    GROUP BY 1, 2, 3
  )
  INSERT INTO check_vitals_hourly (check_id, location_id, hour, samples, lcp_samples, lcp_sum, fcp_samples, fcp_sum,
                                   cls_samples, cls_sum, ttfb_samples, ttfb_sum, load_samples, load_sum,
                                   requests_sum, transfer_sum)
  SELECT raw.* FROM raw
  LEFT JOIN check_vitals_hourly h
    ON h.check_id = raw.check_id AND h.location_id = raw.location_id AND h.hour = raw.hour
  WHERE raw.samples > coalesce(h.samples, 0) AND EXISTS (SELECT 1 FROM checks c WHERE c.id = raw.check_id)
  ON CONFLICT (check_id, hour, location_id) DO UPDATE SET
    samples = EXCLUDED.samples, lcp_samples = EXCLUDED.lcp_samples, lcp_sum = EXCLUDED.lcp_sum,
    fcp_samples = EXCLUDED.fcp_samples, fcp_sum = EXCLUDED.fcp_sum, cls_samples = EXCLUDED.cls_samples,
    cls_sum = EXCLUDED.cls_sum, ttfb_samples = EXCLUDED.ttfb_samples, ttfb_sum = EXCLUDED.ttfb_sum,
    load_samples = EXCLUDED.load_samples, load_sum = EXCLUDED.load_sum, requests_sum = EXCLUDED.requests_sum,
    transfer_sum = EXCLUDED.transfer_sum
  $q$, scope) USING from_at, to_at, only_check;
  GET DIAGNOSTICS vitals = ROW_COUNT;
  RETURN unjudged + vitals;
END
$$;

-- Partitions of runs being replaced: a detail partition past the detail
-- term by its kept runs, or adjacent kept partitions by one that holds them
-- all. Rows are copied into `target` a batch at a time, the target is
-- attached in the sources' place in one short transaction, and the
-- detached sources are then cleared and dropped.
CREATE TABLE run_compactions (
  target      text PRIMARY KEY,
  sources     text[] NOT NULL,
  starts_at   timestamptz NOT NULL,
  ends_at     timestamptz NOT NULL,
  -- Copy every row rather than the kept ones.
  everything  boolean NOT NULL,
  -- Rows up to this id are copied.
  copied_to   uuid,
  verified_at timestamptz,
  swapped_at  timestamptz,
  -- Detached rows up to this id have had their artifacts and results let go.
  cleared_to  uuid,
  created_at  timestamptz NOT NULL DEFAULT now()
);

-- The runs of a source that changed or went after its compaction began,
-- noted by a trigger the compaction puts on the source before it copies
-- anything: the swap brings exactly those up to date in the copy, so it
-- holds runs for as long as they take rather than for a pass over every
-- kept run.
CREATE TABLE run_compaction_changes (
  source text NOT NULL,
  id     uuid NOT NULL,
  PRIMARY KEY (source, id)
);

CREATE FUNCTION note_run_change() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO run_compaction_changes (source, id) VALUES (TG_TABLE_NAME, OLD.id) ON CONFLICT DO NOTHING;
  RETURN NULL;
END
$$;
