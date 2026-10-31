-- A route narrows by severity, and covers incidents or the organization's
-- own infrastructure (locations, runners and tunnels): the location alerts
-- picked under Observability become infrastructure routes, so one list
-- says who hears about everything. Infrastructure alerts are announced, not
-- escalated, so their routes send to a channel.
ALTER TABLE alert_routes
  ADD COLUMN severities text[] NOT NULL DEFAULT '{critical,major,minor}'
    CONSTRAINT alert_routes_severities CHECK (cardinality(severities) > 0 AND severities <@ '{critical,major,minor}'),
  ADD COLUMN subject text NOT NULL DEFAULT 'incidents'
    CONSTRAINT alert_routes_subject CHECK (subject IN ('incidents', 'infrastructure')),
  ADD CONSTRAINT alert_routes_infrastructure CHECK (
    subject = 'incidents' OR (check_id IS NULL AND cardinality(tags) = 0 AND policy_id IS NULL));

INSERT INTO alert_routes (org_id, channel_id, subject, events)
SELECT o.org_id, c.id, 'infrastructure', '{opened,resolved}'
FROM org_observability o
CROSS JOIN LATERAL unnest(o.platform_alert_channel_ids) AS chosen(id)
JOIN alert_channels c ON c.id = chosen.id AND c.org_id = o.org_id AND c.deleted_at IS NULL;

ALTER TABLE org_observability DROP COLUMN platform_alert_channel_ids;

-- What no other route covers goes to the organization's fallback route:
-- one per organization, never deleted, sending to a channel, a policy, or
-- (with neither) the owners and admins by email.
ALTER TABLE alert_routes
  ADD COLUMN fallback boolean NOT NULL DEFAULT false,
  DROP CONSTRAINT alert_routes_target,
  ADD CONSTRAINT alert_routes_target CHECK (num_nonnulls(channel_id, policy_id) = 1
    OR (fallback AND num_nonnulls(channel_id, policy_id) = 0)),
  ADD CONSTRAINT alert_routes_fallback CHECK (NOT fallback OR (project_id IS NULL AND check_id IS NULL
    AND cardinality(tags) = 0 AND subject = 'incidents' AND key IS NULL));
CREATE UNIQUE INDEX alert_routes_fallback_one ON alert_routes (org_id) WHERE fallback;

INSERT INTO alert_routes (org_id, fallback, events)
SELECT id, true, '{opened,acknowledged,resolved}' FROM organizations;

CREATE FUNCTION alert_routes_fallback() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO alert_routes (org_id, fallback, events) VALUES (NEW.id, true, '{opened,acknowledged,resolved}');
  RETURN NEW;
END
$$;
CREATE TRIGGER organizations_fallback_route AFTER INSERT ON organizations
  FOR EACH ROW EXECUTE FUNCTION alert_routes_fallback();

-- A run can page the owners and admins by email, as a fallback route with
-- no channel does, and an incident's outbox rows may then name no channel.
ALTER TABLE escalation_recipients
  ADD COLUMN admins boolean NOT NULL DEFAULT false,
  DROP CONSTRAINT escalation_recipients_one,
  ADD CONSTRAINT escalation_recipients_one CHECK (num_nonnulls(channel_id) + admins::int = 1);

ALTER TABLE notifications DROP CONSTRAINT notifications_target,
  ADD CONSTRAINT notifications_target CHECK (
    channel_id IS NOT NULL OR incident_id IS NOT NULL
    OR event IN ('location.offline', 'location.recovered', 'runner.outdated', 'otlp.span',
                 'tunnel.offline', 'tunnel.recovered', 'channel.failing'));
