-- A connected agent reaches every organization its person ticked ---------------
-- A grant names the organizations it acts in, each with the scopes it holds
-- there: what the person asked for, cut down to what their role and the
-- organization's agent policy allowed when they consented. A grant made for
-- one organization's or one project's MCP endpoint (`/mcp/{org}`,
-- `/mcp/{org}/{project}`) names that organization alone, and the project.
-- Leaving an organization takes it off the grant with the membership.
CREATE TABLE oauth_grant_orgs (
  grant_id   uuid NOT NULL REFERENCES oauth_grants(id) ON DELETE CASCADE,
  org_id     uuid NOT NULL,
  user_id    uuid NOT NULL,
  project_id uuid REFERENCES projects(id) ON DELETE CASCADE,
  scopes     text[] NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (grant_id, org_id),
  FOREIGN KEY (org_id, user_id) REFERENCES memberships (org_id, user_id) ON DELETE CASCADE
);
CREATE INDEX oauth_grant_orgs_org ON oauth_grant_orgs (org_id, grant_id DESC);

INSERT INTO oauth_grant_orgs (grant_id, org_id, user_id, scopes, created_at)
SELECT id, org_id, user_id, scopes, created_at FROM oauth_grants;

-- A grant left in no organization, however its last one went (an admin's
-- disconnect, leaving, a membership or project deleted), is revoked with
-- its tokens. The grant's row is locked first, so two transactions taking
-- its last two organizations at once cannot each see the other's still
-- there.
CREATE FUNCTION oauth_grant_left_empty() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  PERFORM 1 FROM oauth_grants WHERE id = OLD.grant_id FOR UPDATE;
  IF NOT EXISTS (SELECT 1 FROM oauth_grant_orgs WHERE grant_id = OLD.grant_id) THEN
    UPDATE oauth_grants SET revoked_at = now() WHERE id = OLD.grant_id AND revoked_at IS NULL;
    UPDATE oauth_tokens SET revoked_at = now() WHERE grant_id = OLD.grant_id AND revoked_at IS NULL;
  END IF;
  RETURN NULL;
END $$;
CREATE TRIGGER oauth_grant_orgs_left_empty AFTER DELETE ON oauth_grant_orgs
  FOR EACH ROW EXECUTE FUNCTION oauth_grant_left_empty();

-- While a rolling deploy runs the release before beside this one, each
-- reads the other's grants: this release still writes oauth_grants.org_id
-- (the first organization picked), now nullable, and a grant the release
-- before writes, naming org_id alone, gets its organization here. The
-- column, its index and this trigger go a release later. Its cascade from
-- memberships goes now: it would take a grant whole, with every other
-- organization it names, when its first organization's membership goes.
ALTER TABLE oauth_grants
  ALTER COLUMN org_id DROP NOT NULL,
  DROP CONSTRAINT oauth_grants_org_id_user_id_fkey;
CREATE FUNCTION oauth_grant_org_column() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  IF NEW.org_id IS NOT NULL THEN
    INSERT INTO oauth_grant_orgs (grant_id, org_id, user_id, scopes)
    VALUES (NEW.id, NEW.org_id, NEW.user_id, NEW.scopes)
    ON CONFLICT DO NOTHING;
  END IF;
  RETURN NULL;
END $$;
CREATE TRIGGER oauth_grants_org_column AFTER INSERT ON oauth_grants
  FOR EACH ROW EXECUTE FUNCTION oauth_grant_org_column();
