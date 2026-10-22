-- What runners can do, what jobs need, and the offer, acknowledge, lease
-- handshake between them.

-- The capabilities a runner last advertised (job kinds, browsers, slots per
-- resource, labels, isolation, platform), as the protocol carries them.
-- NULL for a runner speaking the first protocol, which advertises nothing
-- and takes any job.
ALTER TABLE runners
  ADD COLUMN capabilities jsonb,
  ADD COLUMN protocol smallint NOT NULL DEFAULT 1;

-- offered: handed to a runner that has not yet said it started the job;
-- an offer it does not acknowledge in time goes back to the queue.
ALTER TABLE jobs DROP CONSTRAINT jobs_status_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_status_check
  CHECK (status IN ('queued', 'offered', 'leased', 'done', 'cancelled'));

-- resource is the slot a job holds on its runner, browser the one it must
-- launch, labels what the runner's operator must have given it, isolation
-- the least the runner must provide. priority orders the queue before
-- anything else, deadline is when a job that has not started is no longer
-- worth starting, and delivery counts how often the platform handed the
-- work to a runner that started it, apart from the attempts a check's own
-- retries make. token_hash is the job's credential while it is offered or
-- leased.
ALTER TABLE jobs
  ADD COLUMN resource text CHECK (resource IN ('cpu', 'browser')),
  ADD COLUMN browser text CHECK (browser IN ('chromium', 'firefox', 'webkit')),
  ADD COLUMN labels text[] NOT NULL DEFAULT '{}',
  ADD COLUMN isolation text NOT NULL DEFAULT 'process' CHECK (isolation IN ('process', 'sandbox')),
  ADD COLUMN priority smallint,
  ADD COLUMN deadline timestamptz,
  ADD COLUMN delivery smallint NOT NULL DEFAULT 0,
  ADD COLUMN token_hash bytea;

-- Requirements and priority follow from the work itself, so every path
-- that queues a job gets them without restating them. A caller that sets
-- resource or priority keeps its own.
--
-- Browser checks launch the browser they name; performance, accessibility,
-- exploring and recording run on Chromium. This is CheckKind::uses_browser,
-- pinned by a test against it.
CREATE FUNCTION job_browser(kind text, payload jsonb, check_kind text, check_config jsonb) RETURNS text
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT CASE
    WHEN kind = 'explore' THEN coalesce(payload->>'browser', 'chromium')
    WHEN kind = 'recording' THEN 'chromium'
    WHEN kind = 'run' AND check_kind = 'browser' THEN coalesce(check_config->>'browser', 'chromium')
    WHEN kind = 'run' AND check_kind IN ('performance', 'accessibility') THEN 'chromium'
    WHEN kind = 'trial' AND payload->'config'->>'kind' = 'browser'
      THEN coalesce(payload->'config'->'config'->>'browser', 'chromium')
    WHEN kind = 'trial' AND payload->'config'->>'kind' IN ('performance', 'accessibility') THEN 'chromium'
  END
$$;

-- Monitors (scheduled runs and their retries) first, then work a person
-- waits on (run now, tests, drafts, recordings), then runs triggered from
-- CI, so a burst from CI never delays a monitor.
CREATE FUNCTION job_priority(kind text, trigger text) RETURNS smallint
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT CASE
    WHEN kind = 'run' AND trigger IN ('schedule', 'retry') THEN 30
    WHEN kind = 'run' AND trigger = 'api' THEN 10
    ELSE 20
  END::smallint
$$;

CREATE FUNCTION job_requirements() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.resource IS NULL THEN
    NEW.browser := job_browser(NEW.kind, NEW.payload,
                               (SELECT c.kind FROM checks c WHERE c.id = NEW.check_id),
                               (SELECT c.config FROM checks c WHERE c.id = NEW.check_id));
    NEW.resource := CASE WHEN NEW.browser IS NULL THEN 'cpu' ELSE 'browser' END;
  END IF;
  IF NEW.priority IS NULL THEN
    NEW.priority := job_priority(NEW.kind, NEW.trigger);
  END IF;
  RETURN NEW;
END $$;

CREATE TRIGGER jobs_requirements BEFORE INSERT ON jobs
  FOR EACH ROW EXECUTE FUNCTION job_requirements();

UPDATE jobs j SET browser = job_browser(j.kind, j.payload, c.kind, c.config), priority = job_priority(j.kind, j.trigger)
FROM jobs j2 LEFT JOIN checks c ON c.id = j2.check_id
WHERE j2.id = j.id;
UPDATE jobs SET resource = CASE WHEN browser IS NULL THEN 'cpu' ELSE 'browser' END;
ALTER TABLE jobs ALTER COLUMN resource SET NOT NULL, ALTER COLUMN priority SET NOT NULL;

-- Whether a runner can run a job: it runs the job's kind, launches its
-- browser, has browser slots for browser work, carries every label the job
-- asks for, and isolates at least as strictly. The claim calls it with the
-- runner's capabilities as plain arrays, so the check stays cheap across a
-- location's whole backlog.
CREATE FUNCTION job_matches(kind text, resource text, browser text, labels text[], isolation text,
                            kinds text[], browsers text[], carried text[], provides text, browser_slots boolean)
RETURNS boolean
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT kind = ANY(kinds)
     AND (browser IS NULL OR browser = ANY(browsers))
     AND (resource <> 'browser' OR browser_slots)
     AND labels <@ carried
     AND (isolation = 'process' OR provides = 'sandbox')
$$;

-- The same against a stored advertisement (the protocol's camelCase shape).
-- With `unprobed_fits` a runner still finding out which browsers launch
-- counts as having them, which is the question "could any runner here ever
-- take this", not "may this one take it now".
CREATE FUNCTION job_fits(capabilities jsonb, kind text, resource text, browser text, labels text[], isolation text,
                         unprobed_fits boolean) RETURNS boolean
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT job_matches(
    kind, resource,
    CASE WHEN unprobed_fits AND NOT coalesce((capabilities->>'browsersProbed')::boolean, false) THEN NULL
         ELSE browser END,
    labels, isolation,
    ARRAY(SELECT jsonb_array_elements_text(coalesce(capabilities->'kinds', '[]'))),
    ARRAY(SELECT b->>'name' FROM jsonb_array_elements(coalesce(capabilities->'browsers', '[]')) b),
    ARRAY(SELECT jsonb_array_elements_text(coalesce(capabilities->'labels', '[]'))),
    capabilities->>'isolation',
    coalesce((capabilities->'slots'->'browser'->>'total')::int, 0) > 0)
$$;

-- A job the runner holding it must stop: taken away while offered or
-- leased (cancelled, requeued after its lease ran out, or deleted with its
-- check, project, location or organization). Delivered on commit to the
-- replica holding the runner's heartbeat, which answers at once. A trigger
-- rather than a call at each site, because most of these are cascades.
CREATE FUNCTION job_withdrawn() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF OLD.runner_id IS NOT NULL THEN
    PERFORM pg_notify('fc_cancel', json_build_object('runner', OLD.runner_id, 'job', OLD.id)::text);
  END IF;
  RETURN NULL;
END $$;

CREATE TRIGGER jobs_withdrawn_update AFTER UPDATE OF status ON jobs
  FOR EACH ROW WHEN (OLD.status IN ('offered', 'leased') AND NEW.status IN ('queued', 'cancelled'))
  EXECUTE FUNCTION job_withdrawn();
CREATE TRIGGER jobs_withdrawn_delete AFTER DELETE ON jobs
  FOR EACH ROW WHEN (OLD.status IN ('offered', 'leased'))
  EXECUTE FUNCTION job_withdrawn();

-- Held jobs by expiry, for the reaper; held jobs per organization at a
-- location, for the claim's fairness; the active jobs of a check, now
-- including offered ones, for the scheduler; a job's credential.
DROP INDEX jobs_leased;
CREATE INDEX jobs_held ON jobs (lease_until) WHERE status IN ('offered', 'leased');
CREATE INDEX jobs_running ON jobs (location_id, org_id) WHERE status IN ('offered', 'leased');
DROP INDEX jobs_active_check;
CREATE INDEX jobs_active_check ON jobs (check_id, location_id) WHERE status IN ('queued', 'offered', 'leased');
CREATE UNIQUE INDEX jobs_token ON jobs (token_hash) WHERE token_hash IS NOT NULL;
CREATE INDEX jobs_deadline ON jobs (deadline) WHERE status = 'queued' AND deadline IS NOT NULL;
