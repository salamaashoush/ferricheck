-- A maintenance window told on a status page. Each occurrence becomes a
-- maintenance report on the page: scheduled once announced, in progress and
-- completed at the window's times. The window itself is unchanged; when it
-- is deleted the announcement loses it, and the loop cancels what it told.
CREATE TABLE maintenance_announcements (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id     uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  window_id  uuid REFERENCES maintenance_windows(id) ON DELETE SET NULL,
  page_id    uuid NOT NULL REFERENCES status_pages(id) ON DELETE CASCADE,
  title      text NOT NULL CHECK (length(title) BETWEEN 1 AND 200),
  message    text NOT NULL CHECK (length(message) BETWEEN 1 AND 5000),
  notify     boolean NOT NULL DEFAULT true,
  created_by uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE (window_id, page_id)
);
CREATE INDEX maintenance_announcements_page ON maintenance_announcements (page_id);

-- The components the maintenance takes down while it runs.
CREATE TABLE maintenance_announcement_components (
  announcement_id uuid NOT NULL REFERENCES maintenance_announcements(id) ON DELETE CASCADE,
  component_id    uuid NOT NULL REFERENCES status_components(id) ON DELETE CASCADE,
  PRIMARY KEY (announcement_id, component_id)
);

-- One report per occurrence of the announced window.
ALTER TABLE status_reports
  ADD COLUMN announcement_id uuid REFERENCES maintenance_announcements(id) ON DELETE SET NULL;
CREATE UNIQUE INDEX status_reports_occurrence ON status_reports (announcement_id, starts_at)
  WHERE announcement_id IS NOT NULL;

-- The occurrence of `w` going on at `instant`, or else the next one; for a
-- window that does not repeat, the window itself. Days and weeks step in
-- the window's time zone, as maintenance_active does.
CREATE FUNCTION maintenance_occurrence(w maintenance_windows, instant timestamptz)
RETURNS TABLE (starts_at timestamptz, ends_at timestamptz)
LANGUAGE sql STABLE AS $$
  WITH span AS (
    SELECT make_interval(secs => extract(epoch FROM w.ends_at - w.starts_at)::double precision) AS length
  ), local AS (
    SELECT instant AT TIME ZONE w.timezone AS now_local,
           w.starts_at AT TIME ZONE w.timezone AS first_local,
           CASE w.recurrence WHEN 'weekly' THEN 'week' ELSE 'day' END AS unit,
           CASE w.recurrence WHEN 'weekly' THEN interval '7 days' ELSE interval '1 day' END AS period
  ), candidate AS (
    SELECT date_trunc(unit, now_local) + (first_local - date_trunc(unit, first_local)) AS start_local,
           now_local, period
    FROM local
  ), latest AS (
    SELECT CASE WHEN start_local > now_local THEN start_local - period ELSE start_local END AS start_local, period
    FROM candidate
  ), chosen AS (
    SELECT CASE
      WHEN w.recurrence = 'none' OR instant < w.starts_at THEN w.starts_at
      WHEN (latest.start_local AT TIME ZONE w.timezone) + span.length > instant
        THEN latest.start_local AT TIME ZONE w.timezone
      ELSE (latest.start_local + latest.period) AT TIME ZONE w.timezone
    END AS starts_at
    FROM latest, span
  )
  SELECT chosen.starts_at, chosen.starts_at + span.length FROM chosen, span
$$;
