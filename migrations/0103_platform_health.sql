-- The control plane watching itself. Each replica says what it runs every
-- 30 seconds, so replicas that disagree (releases, operator keys, clocks)
-- show; each condition the platform alerts on remembers since when it has
-- held and whether its alert went out.
CREATE TABLE replicas (
  id            uuid PRIMARY KEY,
  version       text NOT NULL,
  -- The 8-byte id of the operator key it seals under, never the key.
  operator_key  text NOT NULL,
  internal_url  text,
  clock_skew_ms integer NOT NULL DEFAULT 0,
  started_at    timestamptz NOT NULL,
  seen_at       timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX replicas_seen ON replicas (seen_at);

CREATE TABLE platform_conditions (
  condition  text PRIMARY KEY,
  bad_since  timestamptz,
  alerted_at timestamptz,
  detail     text,
  -- What a condition compares the next reading with.
  memory     jsonb NOT NULL DEFAULT '{}',
  checked_at timestamptz NOT NULL DEFAULT '-infinity'
);
