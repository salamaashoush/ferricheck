-- Sandbox isolation on shared pools.

-- Whether a job runs code its organization chose: a suite's specs, a
-- session's driver, and every job with a browser, whose page the
-- organization picks. The checks a runner judges itself (HTTP, TCP, DNS,
-- SSL, multistep) run none. JobKind::runs_customer_code is the same rule,
-- pinned by a test against it.
CREATE FUNCTION job_runs_customer_code(kind text, browser text) RETURNS boolean
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT kind IN ('suite', 'session', 'recording', 'explore')
      OR (kind IN ('run', 'trial') AND browser IS NOT NULL)
$$;

-- The least isolation a pool's workers must give a job that runs customer
-- code. A public pool serves every organization, so it starts out
-- requiring a sandbox and the API never lets it require less; a private
-- pool chooses. The one public pool that can require less is the one
-- `serve --embedded-runner` registers, whose runner shares the control
-- plane's process and so cannot be isolated from it anyway.
ALTER TABLE locations
  ADD COLUMN isolation text NOT NULL DEFAULT 'process' CHECK (isolation IN ('process', 'sandbox'));
UPDATE locations SET isolation = 'sandbox'
WHERE org_id IS NULL AND id <> '00000000-0000-0000-0000-000000000001';

CREATE FUNCTION location_isolation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.org_id IS NULL THEN
    NEW.isolation := 'sandbox';
  END IF;
  RETURN NEW;
END $$;

CREATE TRIGGER locations_isolation BEFORE INSERT ON locations
  FOR EACH ROW EXECUTE FUNCTION location_isolation();

-- Whether a worker isolating as `provides` may take a job at a pool that
-- requires `required` for customer code. The claim checks it beside the
-- job's own requirement, so work queued before a pool tightened its rule
-- still never reaches a worker the rule now excludes.
CREATE FUNCTION pool_admits(required text, kind text, browser text, provides text) RETURNS boolean
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT required = 'process' OR provides = 'sandbox' OR NOT job_runs_customer_code(kind, browser)
$$;

-- A job running customer code takes its pool's isolation as its own
-- requirement, so the claim, the sweep of work no worker can run and the
-- autoscaling signal all read it from the job.
CREATE OR REPLACE FUNCTION job_requirements() RETURNS trigger LANGUAGE plpgsql AS $$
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
  IF job_runs_customer_code(NEW.kind, NEW.browser)
     AND (SELECT l.isolation FROM locations l WHERE l.id = NEW.location_id) = 'sandbox' THEN
    NEW.isolation := 'sandbox';
  END IF;
  RETURN NEW;
END $$;

UPDATE jobs j SET isolation = 'sandbox'
FROM locations l
WHERE l.id = j.location_id AND l.isolation = 'sandbox' AND j.status = 'queued'
  AND job_runs_customer_code(j.kind, j.browser);
