-- A window covers the checks it names, the checks carrying any of its tags,
-- or every check when it names neither. A recurring window repeats its
-- first occurrence every day or week at the same wall-clock time in its
-- time zone.
ALTER TABLE maintenance_windows
  ADD COLUMN tags text[] NOT NULL DEFAULT '{}',
  ADD COLUMN recurrence text NOT NULL DEFAULT 'none' CHECK (recurrence IN ('none', 'daily', 'weekly')),
  ADD COLUMN timezone text NOT NULL DEFAULT 'UTC';

-- The latest occurrence is found in local time, so a window at 02:00 stays
-- at 02:00 across a daylight saving change, and lasts as long as the first
-- one did. Occurrences never overlap: the API keeps a window shorter than
-- its period.
CREATE FUNCTION maintenance_active(w maintenance_windows, instant timestamptz) RETURNS boolean
LANGUAGE sql STABLE AS $$
  WITH local AS (
    SELECT instant AT TIME ZONE w.timezone AS now_local,
           w.starts_at AT TIME ZONE w.timezone AS first_local,
           CASE w.recurrence WHEN 'weekly' THEN 'week' ELSE 'day' END AS unit,
           CASE w.recurrence WHEN 'weekly' THEN interval '7 days' ELSE interval '1 day' END AS period
  ), candidate AS (
    SELECT date_trunc(unit, now_local) + (first_local - date_trunc(unit, first_local)) AS start_local, now_local, period
    FROM local
  ), latest AS (
    SELECT (CASE WHEN start_local > now_local THEN start_local - period ELSE start_local END) AT TIME ZONE w.timezone
           AS starts_at
    FROM candidate
  )
  SELECT CASE
    WHEN instant < w.starts_at THEN false
    WHEN w.recurrence = 'none' THEN instant < w.ends_at
    ELSE instant < (SELECT starts_at FROM latest)
                   + make_interval(secs => extract(epoch FROM w.ends_at - w.starts_at)::double precision)
  END
$$;
