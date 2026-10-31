-- One table for every value a check reads ------------------------------------

-- A variable is plain (kept and shown in clear) or secret (sealed and never
-- shown again). Both were the same thing in two tables, with a name kept to
-- one kind per scope by an advisory lock; one table makes that the unique
-- index it already has, and lets a list show a project's plain value next
-- to the organization's secret it hides.
ALTER TABLE variables
  ADD COLUMN kind text NOT NULL DEFAULT 'plain' CHECK (kind IN ('plain', 'secret')),
  ALTER COLUMN value DROP NOT NULL,
  ADD COLUMN ciphertext bytea,
  -- 1 when created, one more on every change of value or kind.
  ADD COLUMN version integer NOT NULL DEFAULT 1 CHECK (version > 0),
  -- When a job last received it, moved at most once a minute.
  ADD COLUMN last_used_at timestamptz;

INSERT INTO variables (id, org_id, project_id, environment_id, name, kind, ciphertext, created_at, updated_at)
SELECT id, org_id, project_id, environment_id, name, 'secret', ciphertext, created_at, updated_at FROM secrets;
DROP TABLE secrets;

ALTER TABLE variables
  ALTER COLUMN kind DROP DEFAULT,
  ADD CONSTRAINT variables_holds_its_kind CHECK (
    (kind = 'plain' AND value IS NOT NULL AND ciphertext IS NULL)
    OR (kind = 'secret' AND value IS NULL AND ciphertext IS NOT NULL));

-- Every value a variable has held. A plain value is kept; a secret's sealed
-- value is kept 30 days after it was replaced, so a rotation that broke a
-- check can be undone, and then only who set it and when.
CREATE TABLE variable_versions (
  variable_id   uuid NOT NULL REFERENCES variables(id) ON DELETE CASCADE,
  version       integer NOT NULL,
  kind          text NOT NULL CHECK (kind IN ('plain', 'secret')),
  value         text,
  ciphertext    bytea,
  set_by_user   uuid REFERENCES users(id) ON DELETE SET NULL,
  set_by_key    uuid REFERENCES api_keys(id) ON DELETE SET NULL,
  set_at        timestamptz NOT NULL DEFAULT now(),
  superseded_at timestamptz,
  PRIMARY KEY (variable_id, version)
);
CREATE INDEX variable_versions_expiring ON variable_versions (superseded_at)
  WHERE ciphertext IS NOT NULL AND superseded_at IS NOT NULL;

INSERT INTO variable_versions (variable_id, version, kind, value, ciphertext, set_at)
SELECT id, 1, kind, value, ciphertext, updated_at FROM variables;

-- Which of several values of one name a check reads: the most specific
-- scope's. Every query that chooses orders by this, so the rule is written
-- once.
CREATE FUNCTION variable_rank(project_id uuid, environment_id uuid) RETURNS integer
LANGUAGE sql IMMUTABLE AS $$
  SELECT CASE WHEN environment_id IS NOT NULL THEN 2 WHEN project_id IS NOT NULL THEN 1 ELSE 0 END
$$;

-- What a check or a location reads ------------------------------------------------

-- The names a definition reads, as ferricheck-core extracts them when it is
-- saved: what its runner is sent, what a variable lists as used by, and
-- what deleting one is checked against. Filled for existing rows by the
-- data migration that runs after this one.
ALTER TABLE checks ADD COLUMN reads text[] NOT NULL DEFAULT '{}';
CREATE INDEX checks_reads ON checks USING gin (reads);
ALTER TABLE locations ADD COLUMN reads text[] NOT NULL DEFAULT '{}';

-- The checks a variable is what they read: checks of a live project in its
-- scope whose definition reads the name, that do not set the name
-- themselves, and for which no more specific value of the name exists.
CREATE FUNCTION variable_users(variable uuid) RETURNS TABLE (check_id uuid)
LANGUAGE sql STABLE AS $$
  SELECT c.id
  FROM variables v
  JOIN checks c ON c.org_id = v.org_id AND v.name = ANY(c.reads)
  JOIN projects p ON p.id = c.project_id AND p.deleted_at IS NULL
  WHERE v.id = variable
    AND NOT c.variables ? v.name
    AND (v.project_id IS NULL OR c.project_id = v.project_id)
    AND (v.environment_id IS NULL OR c.environment_id = v.environment_id)
    AND NOT EXISTS (
      SELECT 1 FROM variables o
      WHERE o.org_id = v.org_id AND o.name = v.name
        AND (o.project_id IS NULL OR o.project_id = c.project_id)
        AND (o.environment_id IS NULL OR o.environment_id = c.environment_id)
        AND variable_rank(o.project_id, o.environment_id) > variable_rank(v.project_id, v.environment_id))
$$;

-- A private location's TLS defaults name the organization's own values.
CREATE FUNCTION variable_locations(variable uuid) RETURNS TABLE (location_id uuid)
LANGUAGE sql STABLE AS $$
  SELECT l.id
  FROM variables v JOIN locations l ON l.org_id = v.org_id AND v.name = ANY(l.reads)
  WHERE v.id = variable AND v.project_id IS NULL AND l.deleted_at IS NULL
$$;

-- Steps that need the application's own code (an extractor, the encryption
-- key) and run once, after the SQL migrations, under an advisory lock.
CREATE TABLE data_migrations (
  name       text PRIMARY KEY,
  applied_at timestamptz NOT NULL DEFAULT now()
);

-- The environments a CI trust policy releases ------------------------------------

-- An array could name an environment long deleted; a row cannot, so
-- deleting an environment a policy releases is refused instead.
CREATE TABLE trust_policy_environments (
  policy_id      uuid NOT NULL REFERENCES trust_policies(id) ON DELETE CASCADE,
  project_id     uuid NOT NULL,
  environment_id uuid NOT NULL,
  PRIMARY KEY (policy_id, environment_id),
  FOREIGN KEY (project_id, environment_id) REFERENCES environments (project_id, id)
);
CREATE INDEX trust_policy_environments_environment ON trust_policy_environments (environment_id);

INSERT INTO trust_policy_environments (policy_id, project_id, environment_id)
SELECT p.id, p.project_id, e.id
FROM trust_policies p JOIN environments e ON e.project_id = p.project_id AND e.id = ANY(p.environment_ids);

ALTER TABLE trust_policies DROP COLUMN environment_ids;
