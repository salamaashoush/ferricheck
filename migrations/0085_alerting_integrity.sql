-- Nothing that pages anyone is removed by removing something else. A route
-- names its channel or policy through a key that refuses the delete, and an
-- escalation step's targets become rows with keys of their own instead of
-- an array a delete quietly emptied. Both name a channel or policy of the
-- route's own organization.

ALTER TABLE alert_channels ADD CONSTRAINT alert_channels_org_id_id_key UNIQUE (org_id, id);
ALTER TABLE escalation_policies ADD CONSTRAINT escalation_policies_org_id_id_key UNIQUE (org_id, id);

ALTER TABLE alert_routes
  DROP CONSTRAINT alert_routes_channel_id_fkey,
  DROP CONSTRAINT alert_routes_policy_id_fkey,
  ADD CONSTRAINT alert_routes_channel_fkey FOREIGN KEY (org_id, channel_id) REFERENCES alert_channels (org_id, id),
  ADD CONSTRAINT alert_routes_policy_fkey FOREIGN KEY (org_id, policy_id) REFERENCES escalation_policies (org_id, id);

-- A deleted channel stays until it is purged, so its deliveries keep its
-- name and it can be restored; it is out of every list meanwhile. Deploy
-- files, the CLI and MCP name channels and policies, so a name is unique.
ALTER TABLE alert_channels
  ADD COLUMN deleted_at timestamptz,
  ADD COLUMN deleted_by uuid REFERENCES users(id) ON DELETE SET NULL;

UPDATE alert_channels c SET name = c.name || ' (' || d.n || ')'
FROM (SELECT id, row_number() OVER (PARTITION BY org_id, lower(name) ORDER BY created_at, id) AS n
      FROM alert_channels) d
WHERE d.id = c.id AND d.n > 1;
CREATE UNIQUE INDEX alert_channels_name ON alert_channels (org_id, lower(name)) WHERE deleted_at IS NULL;

UPDATE escalation_policies p SET name = p.name || ' (' || d.n || ')'
FROM (SELECT id, row_number() OVER (PARTITION BY org_id, lower(name) ORDER BY created_at, id) AS n
      FROM escalation_policies) d
WHERE d.id = p.id AND d.n > 1;
CREATE UNIQUE INDEX escalation_policies_name ON escalation_policies (org_id, lower(name));

-- A step waits its delay after the step before it (the first, after the
-- incident opens), so a policy can start again from its first step. It
-- does, `repeat_count` times, `repeat_after_minutes` after its last step,
-- while nobody acknowledges; and pages again from the start an
-- acknowledged incident still open `ack_timeout_minutes` later.
UPDATE escalation_steps s SET delay_minutes = s.delay_minutes - coalesce(
  (SELECT p.delay_minutes FROM escalation_steps p WHERE p.policy_id = s.policy_id AND p.position = s.position - 1), 0);

ALTER TABLE escalation_policies
  ADD COLUMN repeat_count smallint NOT NULL DEFAULT 0 CHECK (repeat_count BETWEEN 0 AND 9),
  ADD COLUMN repeat_after_minutes integer NOT NULL DEFAULT 30 CHECK (repeat_after_minutes BETWEEN 1 AND 1440),
  ADD COLUMN ack_timeout_minutes integer CHECK (ack_timeout_minutes BETWEEN 30 AND 4320);

CREATE TABLE escalation_targets (
  policy_id  uuid NOT NULL,
  position   smallint NOT NULL,
  ordinal    smallint NOT NULL,
  org_id     uuid NOT NULL,
  channel_id uuid,
  PRIMARY KEY (policy_id, position, ordinal),
  FOREIGN KEY (policy_id, position) REFERENCES escalation_steps (policy_id, position) ON DELETE CASCADE,
  FOREIGN KEY (org_id, policy_id) REFERENCES escalation_policies (org_id, id) ON DELETE CASCADE,
  FOREIGN KEY (org_id, channel_id) REFERENCES alert_channels (org_id, id),
  CONSTRAINT escalation_targets_one CHECK (num_nonnulls(channel_id) = 1)
);
CREATE INDEX escalation_targets_channel ON escalation_targets (channel_id) WHERE channel_id IS NOT NULL;

INSERT INTO escalation_targets (policy_id, position, ordinal, org_id, channel_id)
SELECT s.policy_id, s.position, (t.ordinal - 1)::smallint, p.org_id, t.channel_id
FROM escalation_steps s
JOIN escalation_policies p ON p.id = s.policy_id
CROSS JOIN LATERAL unnest(s.channel_ids) WITH ORDINALITY AS t (channel_id, ordinal)
WHERE EXISTS (SELECT 1 FROM alert_channels c WHERE c.id = t.channel_id AND c.org_id = p.org_id);

ALTER TABLE escalation_steps DROP COLUMN channel_ids;

-- Reminders were a route's; repeating is the policy's now. A route that
-- reminded a channel sends to a policy paging that channel and repeating
-- as often; one that reminded through a policy makes its policy repeat.
INSERT INTO escalation_policies (org_id, name, repeat_count, repeat_after_minutes)
SELECT DISTINCT r.org_id, 'Remind ' || c.name || ' every ' || r.remind_minutes || ' min', 9, r.remind_minutes
FROM alert_routes r JOIN alert_channels c ON c.id = r.channel_id
WHERE r.remind_minutes IS NOT NULL
ON CONFLICT DO NOTHING;

INSERT INTO escalation_steps (policy_id, position, delay_minutes)
SELECT p.id, 0, 0 FROM escalation_policies p
WHERE NOT EXISTS (SELECT 1 FROM escalation_steps s WHERE s.policy_id = p.id)
  AND p.repeat_count = 9 AND p.name LIKE 'Remind % every % min';

INSERT INTO escalation_targets (policy_id, position, ordinal, org_id, channel_id)
SELECT DISTINCT ON (p.id) p.id, 0, 0, p.org_id, c.id
FROM alert_routes r
JOIN alert_channels c ON c.id = r.channel_id
JOIN escalation_policies p ON p.org_id = r.org_id
  AND lower(p.name) = lower('Remind ' || c.name || ' every ' || r.remind_minutes || ' min')
WHERE r.remind_minutes IS NOT NULL
  AND NOT EXISTS (SELECT 1 FROM escalation_targets t WHERE t.policy_id = p.id);

UPDATE alert_routes r SET policy_id = p.id, channel_id = NULL,
  events = CASE WHEN 'opened' = ANY(r.events) THEN r.events ELSE r.events || '{opened}' END
FROM alert_channels c, escalation_policies p
WHERE r.remind_minutes IS NOT NULL AND c.id = r.channel_id AND p.org_id = r.org_id
  AND lower(p.name) = lower('Remind ' || c.name || ' every ' || r.remind_minutes || ' min');

UPDATE escalation_policies p SET repeat_count = 9, repeat_after_minutes = r.remind_minutes
FROM alert_routes r
WHERE r.policy_id = p.id AND r.remind_minutes IS NOT NULL AND p.repeat_count = 0;

ALTER TABLE alert_routes DROP COLUMN remind_minutes;
