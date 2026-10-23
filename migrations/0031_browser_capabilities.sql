-- Browser checks on several browsers at once, the project files a check's
-- browser starts from, and how long videos are kept.

-- A browser check naming several browsers runs them all in one job, one
-- after another, so the job needs a runner that launches every one of
-- them. `browser` stays the first, which slot accounting and metering
-- read; `browsers` holds them all when there is more than one.
ALTER TABLE jobs ADD COLUMN browsers text[] NOT NULL DEFAULT '{}';

CREATE FUNCTION job_browsers(kind text, payload jsonb, check_kind text, check_config jsonb) RETURNS text[]
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT ARRAY(SELECT jsonb_array_elements_text(CASE
    WHEN kind = 'run' AND check_kind = 'browser' AND jsonb_typeof(check_config->'browsers') = 'array'
      THEN check_config->'browsers'
    WHEN kind = 'trial' AND payload->'config'->>'kind' = 'browser'
         AND jsonb_typeof(payload->'config'->'config'->'browsers') = 'array'
      THEN payload->'config'->'config'->'browsers'
    ELSE '[]'::jsonb
  END))
$$;

CREATE OR REPLACE FUNCTION job_requirements() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.resource IS NULL THEN
    NEW.browser := job_browser(NEW.kind, NEW.payload,
                               (SELECT c.kind FROM checks c WHERE c.id = NEW.check_id),
                               (SELECT c.config FROM checks c WHERE c.id = NEW.check_id));
    NEW.browsers := job_browsers(NEW.kind, NEW.payload,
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

-- As before, and the runner launches every browser the job needs.
DROP FUNCTION job_fits(jsonb, text, text, text, text[], text, boolean);
DROP FUNCTION job_matches(text, text, text, text[], text, text[], text[], text[], text, boolean);

CREATE FUNCTION job_matches(kind text, resource text, browser text, needed text[], labels text[], isolation text,
                            kinds text[], browsers text[], carried text[], provides text, browser_slots boolean)
RETURNS boolean
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT kind = ANY(kinds)
     AND (browser IS NULL OR browser = ANY(browsers))
     AND needed <@ browsers
     AND (resource <> 'browser' OR browser_slots)
     AND labels <@ carried
     AND (isolation = 'process' OR provides = 'sandbox')
$$;

CREATE FUNCTION job_fits(capabilities jsonb, kind text, resource text, browser text, needed text[], labels text[],
                         isolation text, unprobed_fits boolean) RETURNS boolean
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
  SELECT job_matches(
    kind, resource,
    CASE WHEN unprobed_fits AND NOT coalesce((capabilities->>'browsersProbed')::boolean, false) THEN NULL
         ELSE browser END,
    CASE WHEN unprobed_fits AND NOT coalesce((capabilities->>'browsersProbed')::boolean, false) THEN '{}'
         ELSE needed END,
    labels, isolation,
    ARRAY(SELECT jsonb_array_elements_text(coalesce(capabilities->'kinds', '[]'))),
    ARRAY(SELECT b->>'name' FROM jsonb_array_elements(coalesce(capabilities->'browsers', '[]')) b),
    ARRAY(SELECT jsonb_array_elements_text(coalesce(capabilities->'labels', '[]'))),
    capabilities->>'isolation',
    coalesce((capabilities->'slots'->'browser'->>'total')::int, 0) > 0)
$$;

-- Files a project's browser checks start from: a storage state (cookies
-- and local storage, so a page starts signed in) or a HAR archive to
-- answer requests from. Sealed like secrets, since a storage state is a
-- credential, and opened only into the job of a check that names it.
-- `summary` is what the content said about itself when it was saved,
-- which is all the API ever shows of it.
CREATE TABLE browser_files (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id      uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id  uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  kind        text NOT NULL CHECK (kind IN ('storage_state', 'har')),
  name        text NOT NULL,
  ciphertext  bytea NOT NULL,
  size        integer NOT NULL CHECK (size >= 0),
  summary     jsonb NOT NULL DEFAULT '{}',
  created_by  uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at  timestamptz NOT NULL DEFAULT now(),
  updated_at  timestamptz NOT NULL DEFAULT now(),
  UNIQUE (project_id, kind, name)
);
CREATE INDEX browser_files_org ON browser_files (org_id);

-- Videos are the heaviest artifact, so an organization can keep them for
-- less time than its traces and screenshots.
ALTER TABLE organizations
  ADD COLUMN video_retention_days integer CHECK (video_retention_days BETWEEN 1 AND 3650);
