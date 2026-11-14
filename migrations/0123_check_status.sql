-- A check's status across its locations, the one every list, filter,
-- count and sort reads: paused when disabled, else failing when any
-- location's last run failed or erred, degraded when any degraded,
-- pending before any ran, passing otherwise.
CREATE FUNCTION check_status(check_id uuid, enabled boolean) RETURNS text
LANGUAGE sql STABLE AS $$
  SELECT CASE
    WHEN NOT enabled THEN 'paused'
    ELSE (SELECT CASE
                   WHEN bool_or(s.status IN ('failed', 'error')) THEN 'failing'
                   WHEN bool_or(s.status = 'degraded') THEN 'degraded'
                   WHEN count(*) = 0 THEN 'pending'
                   ELSE 'passing'
                 END
          FROM check_state s WHERE s.check_id = check_status.check_id)
  END
$$;

-- Where a status sorts in a list, worst first.
CREATE FUNCTION check_status_rank(status text) RETURNS integer
LANGUAGE sql IMMUTABLE AS $$
  SELECT CASE status WHEN 'failing' THEN 0 WHEN 'degraded' THEN 1 WHEN 'pending' THEN 2
                     WHEN 'passing' THEN 3 ELSE 4 END
$$;
