-- Who is on call. A schedule has a time zone and layers, each a rotation of
-- members taking shifts of a fixed length from its start, optionally only
-- in some weekly hours; a later layer wins over an earlier one where both
-- have someone, and overrides win over every layer. Editing the layers ends
-- the old ones and starts new ones from then, so past shifts stay as they
-- were. A deleted schedule can be restored for 30 days.
CREATE TABLE on_call_schedules (
  id         uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id     uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  name       text NOT NULL,
  time_zone  text NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  deleted_at timestamptz,
  deleted_by uuid REFERENCES users(id) ON DELETE SET NULL,
  UNIQUE (org_id, id)
);
CREATE UNIQUE INDEX schedules_name ON on_call_schedules (org_id, lower(name)) WHERE deleted_at IS NULL;

CREATE TABLE on_call_layers (
  id             uuid PRIMARY KEY DEFAULT uuidv7(),
  schedule_id    uuid NOT NULL REFERENCES on_call_schedules(id) ON DELETE CASCADE,
  position       smallint NOT NULL,
  name           text NOT NULL,
  -- The first handoff; shifts follow every `shift_minutes` from it.
  starts_at      timestamptz NOT NULL,
  shift_minutes  integer NOT NULL CHECK (shift_minutes BETWEEN 60 AND 40320),
  -- [{ "day": 0-6 (Monday first), "from": "09:00", "to": "17:00" }] in the
  -- schedule's time zone; empty is every hour of the week.
  hours          jsonb NOT NULL DEFAULT '[]',
  effective_from timestamptz NOT NULL DEFAULT now(),
  effective_to   timestamptz,
  CHECK (effective_to IS NULL OR effective_to >= effective_from)
);
CREATE INDEX on_call_layers_schedule ON on_call_layers (schedule_id, position);

CREATE TABLE on_call_layer_members (
  layer_id uuid NOT NULL REFERENCES on_call_layers(id) ON DELETE CASCADE,
  position smallint NOT NULL,
  user_id  uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  PRIMARY KEY (layer_id, position)
);
CREATE INDEX on_call_layer_members_user ON on_call_layer_members (user_id);

CREATE TABLE on_call_overrides (
  id          uuid PRIMARY KEY DEFAULT uuidv7(),
  schedule_id uuid NOT NULL REFERENCES on_call_schedules(id) ON DELETE CASCADE,
  user_id     uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  starts_at   timestamptz NOT NULL,
  ends_at     timestamptz NOT NULL,
  created_by  uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at  timestamptz NOT NULL DEFAULT now(),
  CHECK (ends_at > starts_at)
);
CREATE INDEX on_call_overrides_schedule ON on_call_overrides (schedule_id, ends_at);

-- A step pages channels, on_call_schedules (whoever is on call then) and members.
ALTER TABLE escalation_targets
  ADD COLUMN schedule_id uuid,
  ADD COLUMN user_id uuid REFERENCES users(id) ON DELETE CASCADE,
  ADD CONSTRAINT escalation_targets_schedule_fkey FOREIGN KEY (org_id, schedule_id) REFERENCES on_call_schedules (org_id, id),
  DROP CONSTRAINT escalation_targets_one,
  ADD CONSTRAINT escalation_targets_one CHECK (num_nonnulls(channel_id, schedule_id, user_id) = 1);
CREATE INDEX escalation_targets_schedule ON escalation_targets (schedule_id) WHERE schedule_id IS NOT NULL;

-- A run that paged a person remembers them, so they hear the incident end.
ALTER TABLE escalation_recipients
  ADD COLUMN user_id uuid REFERENCES users(id) ON DELETE CASCADE,
  DROP CONSTRAINT escalation_recipients_one,
  DROP CONSTRAINT escalation_recipients_run_id_channel_id_key,
  ADD CONSTRAINT escalation_recipients_one CHECK (num_nonnulls(channel_id, user_id) + admins::int = 1),
  ADD CONSTRAINT escalation_recipients_unique UNIQUE NULLS NOT DISTINCT (run_id, channel_id, user_id, admins);

-- How a person is reached when paged: by email to their account's address,
-- and by push to each browser they turned it on in.
CREATE TABLE push_subscriptions (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  user_id      uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  endpoint     text NOT NULL UNIQUE,
  -- encrypted JSON { p256dh, auth }: whoever holds them can push to it.
  keys         bytea NOT NULL,
  label        text NOT NULL DEFAULT '',
  created_at   timestamptz NOT NULL DEFAULT now(),
  last_used_at timestamptz
);
CREATE INDEX push_subscriptions_user ON push_subscriptions (user_id);

-- Which ways, and after how many minutes, for urgent (critical and major)
-- and not urgent (minor) incidents. A person with none is emailed at once.
CREATE TABLE notification_rules (
  user_id       uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  urgency       text NOT NULL CHECK (urgency IN ('urgent', 'not_urgent')),
  method        text NOT NULL CHECK (method IN ('email', 'push')),
  after_minutes integer NOT NULL CHECK (after_minutes BETWEEN 0 AND 60),
  PRIMARY KEY (user_id, urgency, method)
);

-- A person's calendar feed of their shifts, by a token in its URL.
CREATE TABLE calendar_tokens (
  user_id    uuid PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
  token_hash bytea NOT NULL UNIQUE,
  created_at timestamptz NOT NULL DEFAULT now()
);

-- A message to a person names them and how it reached them.
ALTER TABLE notifications
  ADD COLUMN user_id uuid REFERENCES users(id) ON DELETE CASCADE,
  ADD COLUMN method text CHECK (method IN ('email', 'push'));

-- Someone leaving the organization leaves its rotations, overrides and
-- policy steps; each schedule left without them is reported to the owners
-- and admins once, by email.
CREATE FUNCTION schedules_member_left() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO notifications (org_id, event, payload)
  SELECT DISTINCT s.org_id, 'schedule.left', jsonb_build_object(
    'subject', jsonb_build_object('kind', 'schedule', 'id', s.id, 'name', s.name),
    'title', s.name || ' lost ' || (SELECT name FROM users WHERE id = OLD.user_id) || ', who left the organization',
    'severity', 'major',
    'dedupKey', 'schedule:' || s.id || ':' || OLD.user_id)
  FROM on_call_schedules s
  JOIN on_call_layers l ON l.schedule_id = s.id AND l.effective_to IS NULL
  JOIN on_call_layer_members m ON m.layer_id = l.id AND m.user_id = OLD.user_id
  WHERE s.org_id = OLD.org_id AND s.deleted_at IS NULL;
  DELETE FROM on_call_layer_members m USING on_call_layers l, on_call_schedules s
  WHERE m.layer_id = l.id AND l.schedule_id = s.id AND s.org_id = OLD.org_id AND m.user_id = OLD.user_id;
  DELETE FROM on_call_overrides o USING on_call_schedules s
  WHERE o.schedule_id = s.id AND s.org_id = OLD.org_id AND o.user_id = OLD.user_id;
  DELETE FROM escalation_targets WHERE org_id = OLD.org_id AND user_id = OLD.user_id;
  RETURN OLD;
END
$$;
CREATE TRIGGER memberships_left_on_call AFTER DELETE ON memberships
  FOR EACH ROW EXECUTE FUNCTION schedules_member_left();

ALTER TABLE notifications DROP COLUMN kind;
ALTER TABLE notifications ADD COLUMN kind text GENERATED ALWAYS AS (
  CASE
    WHEN event = 'test' THEN 'test'
    WHEN event = 'otlp.span' THEN 'span'
    WHEN incident_id IS NOT NULL THEN 'incident'
    WHEN event IN ('location.offline', 'location.recovered', 'runner.outdated', 'tunnel.offline',
                   'tunnel.recovered', 'channel.failing', 'schedule.left') THEN 'infrastructure'
    ELSE 'event'
  END) STORED;
CREATE INDEX notifications_kind ON notifications (org_id, kind, id DESC);

ALTER TABLE notifications DROP CONSTRAINT notifications_target,
  ADD CONSTRAINT notifications_target CHECK (
    channel_id IS NOT NULL OR incident_id IS NOT NULL
    OR event IN ('location.offline', 'location.recovered', 'runner.outdated', 'otlp.span',
                 'tunnel.offline', 'tunnel.recovered', 'channel.failing', 'schedule.left'));

