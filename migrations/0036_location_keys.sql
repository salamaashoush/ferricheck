-- The secrets runners join a location with. Any number of processes start
-- with one key; each registers for a runner identity of its own, so fifty
-- pods are fifty runners. A key is shown once; the list keeps its last
-- four characters. Revoking one blocks new registrations.
CREATE TABLE location_keys (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  location_id  uuid NOT NULL REFERENCES locations(id) ON DELETE CASCADE,
  name         text NOT NULL,
  token_hash   bytea NOT NULL UNIQUE,
  last_four    text NOT NULL,
  -- Merged into the labels of every runner that joins with the key.
  labels       text[] NOT NULL DEFAULT '{}',
  created_by   uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at   timestamptz NOT NULL DEFAULT now(),
  last_used_at timestamptz,
  expires_at   timestamptz,
  revoked_at   timestamptz
);
CREATE INDEX location_keys_location ON location_keys (location_id, created_at);

-- A registered runner has no token of its own: it is the `instance` a
-- process keeps in its work directory, holding a session token renewed by
-- heartbeat. The current and the previous session token both work until
-- they expire, so a claim sent while a heartbeat renews is not refused.
-- Runners added by hand keep their `fcr_` token.
ALTER TABLE runners
  ALTER COLUMN token_hash DROP NOT NULL,
  ADD COLUMN key_id uuid REFERENCES location_keys(id) ON DELETE SET NULL,
  ADD COLUMN instance uuid,
  ADD COLUMN hostname text,
  ADD COLUMN session_hash bytea UNIQUE,
  ADD COLUMN session_expires_at timestamptz,
  ADD COLUMN previous_session_hash bytea UNIQUE,
  ADD COLUMN previous_session_expires_at timestamptz,
  -- Asked to finish what it holds, take nothing more and exit.
  ADD COLUMN drain_at timestamptz,
  -- Said goodbye when it stopped, so its silence is a disconnect rather
  -- than a loss. Cleared when it calls in again.
  ADD COLUMN goodbye_at timestamptz,
  ADD CONSTRAINT runners_credential CHECK (token_hash IS NOT NULL OR instance IS NOT NULL);

CREATE UNIQUE INDEX runners_instance ON runners (location_id, instance)
  WHERE instance IS NOT NULL AND revoked_at IS NULL;
CREATE INDEX runners_key ON runners (key_id) WHERE key_id IS NOT NULL;
-- Registered runners long offline, for the pruning loop.
CREATE INDEX runners_registered_seen ON runners (coalesce(last_seen_at, created_at))
  WHERE instance IS NOT NULL;
