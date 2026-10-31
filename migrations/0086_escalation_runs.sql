-- What a route owes an open incident: the escalation it started, as a
-- copy of the plan it had then, so editing or deleting the route or its
-- policy never changes who an open incident pages next. A run held by a
-- mute or maintenance window pages once the window ends. Acknowledging
-- stops a run until its policy's acknowledgement timeout, if any; resolving
-- deletes it.
CREATE TABLE escalation_runs (
  id              uuid PRIMARY KEY DEFAULT uuidv7(),
  incident_id     uuid NOT NULL REFERENCES incidents(id) ON DELETE CASCADE,
  route_id        uuid REFERENCES alert_routes(id) ON DELETE SET NULL,
  -- { events, steps: [{ delayMinutes, targets: [{ channel }] }], repeat,
  --   repeatAfterMinutes, ackTimeoutMinutes, policyId, policyName }
  plan            jsonb NOT NULL,
  round           smallint NOT NULL DEFAULT 0,
  next_step       smallint NOT NULL DEFAULT 0,
  due_at          timestamptz,
  held            boolean NOT NULL DEFAULT false,
  acknowledged_at timestamptz,
  created_at      timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX escalation_runs_due ON escalation_runs (due_at) WHERE due_at IS NOT NULL;
CREATE INDEX escalation_runs_incident ON escalation_runs (incident_id);

-- Everyone a run has paged. Acknowledgement and resolution go to them,
-- whatever the routes say by then, so an incident tool that opened an
-- alert is always told to close it. A channel someone paged cannot be
-- deleted while the incident is open.
CREATE TABLE escalation_recipients (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  run_id     uuid NOT NULL REFERENCES escalation_runs(id) ON DELETE CASCADE,
  channel_id uuid REFERENCES alert_channels(id),
  paged_at   timestamptz NOT NULL DEFAULT now(),
  CONSTRAINT escalation_recipients_one CHECK (num_nonnulls(channel_id) = 1),
  UNIQUE NULLS NOT DISTINCT (run_id, channel_id)
);
CREATE INDEX escalation_recipients_channel ON escalation_recipients (channel_id) WHERE channel_id IS NOT NULL;

-- Open incidents carry on from the step they reached, under the plan their
-- route has now.
INSERT INTO escalation_runs (incident_id, route_id, plan, next_step, due_at, acknowledged_at)
SELECT a.incident_id, a.route_id,
       jsonb_build_object(
         'events', to_jsonb(r.events),
         'steps', CASE WHEN r.policy_id IS NULL
           THEN jsonb_build_array(jsonb_build_object('delayMinutes', 0,
                  'targets', jsonb_build_array(jsonb_build_object('channel', r.channel_id))))
           ELSE coalesce((SELECT jsonb_agg(jsonb_build_object('delayMinutes', s.delay_minutes,
                  'targets', (SELECT coalesce(jsonb_agg(jsonb_build_object('channel', t.channel_id) ORDER BY t.ordinal), '[]')
                              FROM escalation_targets t WHERE t.policy_id = s.policy_id AND t.position = s.position))
                  ORDER BY s.position) FROM escalation_steps s WHERE s.policy_id = r.policy_id), '[]') END,
         'repeat', coalesce(p.repeat_count, 0),
         'repeatAfterMinutes', coalesce(p.repeat_after_minutes, 30),
         'ackTimeoutMinutes', p.ack_timeout_minutes,
         'policyId', p.id,
         'policyName', p.name),
       CASE WHEN r.policy_id IS NULL THEN 1 ELSE a.next_step END,
       CASE WHEN i.status = 'open' THEN a.step_at END,
       CASE WHEN i.status = 'acknowledged' THEN i.acknowledged_at END
FROM incident_alerts a
JOIN alert_routes r ON r.id = a.route_id
JOIN incidents i ON i.id = a.incident_id
LEFT JOIN escalation_policies p ON p.id = r.policy_id
WHERE i.status <> 'resolved';

-- A route straight to a channel kept nothing; it gets a finished run, so
-- the incident's resolution still reaches the channel.
INSERT INTO escalation_runs (incident_id, route_id, plan, next_step, acknowledged_at)
SELECT i.id, r.id,
       jsonb_build_object('events', to_jsonb(r.events),
         'steps', jsonb_build_array(jsonb_build_object('delayMinutes', 0,
                    'targets', jsonb_build_array(jsonb_build_object('channel', r.channel_id)))),
         'repeat', 0, 'repeatAfterMinutes', 30, 'ackTimeoutMinutes', NULL, 'policyId', NULL, 'policyName', NULL),
       1, i.acknowledged_at
FROM incidents i
JOIN alert_routes r ON r.org_id = i.org_id AND r.channel_id IS NOT NULL
LEFT JOIN checks c ON c.id = i.check_id
WHERE i.status <> 'resolved'
  AND (r.project_id IS NULL OR r.project_id = i.project_id)
  AND (r.check_id IS NULL OR r.check_id = c.id)
  AND (cardinality(r.tags) = 0 OR r.tags && c.tags)
  AND NOT EXISTS (SELECT 1 FROM escalation_runs e WHERE e.incident_id = i.id AND e.route_id = r.id);

-- Who they already paged is what the outbox sent them about the incident.
INSERT INTO escalation_recipients (run_id, channel_id)
SELECT DISTINCT e.id, n.channel_id
FROM escalation_runs e
JOIN notifications n ON n.incident_id = e.incident_id AND n.channel_id IS NOT NULL
WHERE EXISTS (SELECT 1 FROM jsonb_array_elements(e.plan->'steps') s, jsonb_array_elements(s->'targets') t
              WHERE (t->>'channel')::uuid = n.channel_id)
ON CONFLICT DO NOTHING;

DROP TABLE incident_alerts;
