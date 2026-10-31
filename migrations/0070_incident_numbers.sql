-- Incidents are numbered per organization (INC-42) so people can name one in
-- chat, commits and the CLI. A trigger takes the next number for every
-- insert, so the engine and the API cannot disagree on how.
ALTER TABLE organizations ADD COLUMN incident_count integer NOT NULL DEFAULT 0;

ALTER TABLE incidents ADD COLUMN number integer;
UPDATE incidents i SET number = n.number
FROM (SELECT id, row_number() OVER (PARTITION BY org_id ORDER BY opened_at, id)::int AS number FROM incidents) n
WHERE n.id = i.id;
UPDATE organizations o SET incident_count = coalesce((SELECT max(number) FROM incidents WHERE org_id = o.id), 0);
ALTER TABLE incidents
  ALTER COLUMN number SET NOT NULL,
  ADD CONSTRAINT incidents_number UNIQUE (org_id, number);

CREATE FUNCTION incidents_number() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  UPDATE organizations SET incident_count = incident_count + 1 WHERE id = NEW.org_id
  RETURNING incident_count INTO NEW.number;
  RETURN NEW;
END
$$;
CREATE TRIGGER incidents_number BEFORE INSERT ON incidents FOR EACH ROW EXECUTE FUNCTION incidents_number();

-- How a resolved incident ended: fixed, or not an incident at all (a false
-- alarm), which reports leave out of incident counts and times.
ALTER TABLE incidents ADD COLUMN resolution text CHECK (resolution IN ('fixed', 'not_an_incident'));
UPDATE incidents SET resolution = 'fixed' WHERE status = 'resolved';
ALTER TABLE incidents ADD CONSTRAINT incidents_resolution CHECK ((status = 'resolved') = (resolution IS NOT NULL));
