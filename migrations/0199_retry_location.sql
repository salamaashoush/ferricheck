-- Another of a check's locations to retry a failed attempt from: one not
-- paused and with a runner online, preferring locations not already failing
-- and coming back to the judged location only when nothing else is left.
-- NULL when no other location could take it. One definition for a run
-- recorded alone and for runs the platform records by set.
CREATE FUNCTION retry_location(retried_check uuid, failed_at uuid, judged_at uuid) RETURNS uuid
LANGUAGE sql VOLATILE AS $$
  SELECT cl.location_id FROM check_locations cl JOIN locations l ON l.id = cl.location_id
  WHERE cl.check_id = retried_check AND cl.location_id <> failed_at AND l.paused_at IS NULL
    AND EXISTS (SELECT 1 FROM runners r
                WHERE r.location_id = cl.location_id AND r.revoked_at IS NULL
                  AND r.last_seen_at > now() - interval '2 minutes')
  ORDER BY cl.location_id = judged_at,
           EXISTS (SELECT 1 FROM check_state s
                   WHERE s.check_id = retried_check AND s.location_id = cl.location_id AND s.consecutive_failures > 0),
           random()
  LIMIT 1
$$;
