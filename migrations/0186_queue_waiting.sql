-- How many jobs are due at a location, of one organization when given,
-- counted up to `most`: what a claim's answer tells the runner, which shows
-- it for autoscaling. Counting all of them read the whole queue on every
-- claim. Work past its deadline is not counted: it is about to be recorded
-- as not run, and no runner will be given it. Each part is read in the
-- order of the claim's indexes, as the claim reads them, so reading the
-- table instead would mean sorting it whole.
CREATE FUNCTION queue_waiting(location uuid, only_org uuid, most bigint) RETURNS TABLE (queued bigint)
LANGUAGE sql STABLE AS $$
  SELECT count(*) FROM (
    (SELECT 1 FROM jobs j
     WHERE j.location_id = location AND queue_open_at(j.status, j.deadline, j.scheduled_at) <= now()
       AND (only_org IS NULL OR j.org_id = only_org)
     ORDER BY j.org_id, j.resource, j.priority DESC, queue_open_at(j.status, j.deadline, j.scheduled_at)
     LIMIT (SELECT most))
    UNION ALL
    (SELECT 1 FROM jobs j
     WHERE j.location_id = location AND queue_deadline(j.status, j.deadline) > now() AND j.scheduled_at <= now()
       AND (only_org IS NULL OR j.org_id = only_org)
     ORDER BY j.org_id, j.resource, j.priority DESC, queue_deadline(j.status, j.deadline)
     LIMIT (SELECT most))
    LIMIT (SELECT most)
  ) waiting
$$;
