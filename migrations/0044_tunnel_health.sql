-- The secrets a tunnel's agents start with. A tunnel holds several named,
-- revocable keys so one can be rotated without an outage: create a second,
-- roll the agents onto it, revoke the first. A key is shown once; the list
-- keeps its last four characters. Each key pins its tunnel, so an agent
-- never needs the tunnel's name to be refused another tunnel's work.
CREATE TABLE tunnel_keys (
  id           uuid PRIMARY KEY DEFAULT uuidv7(),
  tunnel_id    uuid NOT NULL REFERENCES tunnels(id) ON DELETE CASCADE,
  name         text NOT NULL,
  token_hash   bytea NOT NULL UNIQUE,
  last_four    text NOT NULL,
  created_by   uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at   timestamptz NOT NULL DEFAULT now(),
  last_used_at timestamptz,
  expires_at   timestamptz,
  revoked_at   timestamptz
);
CREATE INDEX tunnel_keys_tunnel ON tunnel_keys (tunnel_id, created_at);

-- Keys are the only credential. A tunnel's single token has no key to
-- become (its last four characters were never kept), so agents started
-- with one enrol again with a key.
ALTER TABLE tunnels
  DROP COLUMN token_hash,
  DROP COLUMN token_rotated_at,
  ADD COLUMN description text NOT NULL DEFAULT '',
  -- Admins hear when the tunnel's checks have had no agent this long;
  -- NULL turns the alert off.
  ADD COLUMN offline_alert_minutes integer DEFAULT 5
    CHECK (offline_alert_minutes BETWEEN 1 AND 1440),
  ADD COLUMN offline_alerted_at timestamptz,
  -- Survives the agents' history, which is kept 30 days, so a tunnel that
  -- once had an agent never reads as never connected again.
  ADD COLUMN last_connected_at timestamptz;

-- One row per agent process, from its first socket to its last: what it
-- said about itself, and how it left. `tunnel_agents` stays the routing
-- table of live sockets; this is what the page lists once they are gone.
CREATE TABLE tunnel_agent_sessions (
  id              uuid PRIMARY KEY DEFAULT uuidv7(),
  tunnel_id       uuid NOT NULL REFERENCES tunnels(id) ON DELETE CASCADE,
  agent_id        uuid NOT NULL,
  key_id          uuid REFERENCES tunnel_keys(id) ON DELETE SET NULL,
  hostname        text,
  version         text,
  address         text,
  -- The `--name` it was started with, when it gave one: the key decides
  -- the tunnel, so a name left behind by a rename is shown, not refused.
  name_given      text,
  sockets_wanted  smallint NOT NULL,
  -- Its own `--allow` list, which narrows the tunnel's; NULL when none.
  allowlist       text[],
  protocol        smallint NOT NULL,
  connected_at    timestamptz NOT NULL DEFAULT now(),
  last_seen_at    timestamptz NOT NULL DEFAULT now(),
  disconnected_at timestamptz,
  reason          text CHECK (reason IN ('goodbye', 'lost', 'kicked', 'key_revoked')),
  UNIQUE (tunnel_id, agent_id),
  CHECK ((disconnected_at IS NULL) = (reason IS NULL))
);
CREATE INDEX tunnel_agent_sessions_key ON tunnel_agent_sessions (key_id) WHERE key_id IS NOT NULL;
CREATE INDEX tunnel_agent_sessions_open ON tunnel_agent_sessions (tunnel_id) WHERE disconnected_at IS NULL;

ALTER TABLE tunnel_agents
  ADD COLUMN key_id uuid REFERENCES tunnel_keys(id) ON DELETE SET NULL;
CREATE INDEX tunnel_agents_agent ON tunnel_agents (tunnel_id, agent_id);

-- A run through a tunnel that had no agent for a connection it tried, and
-- failed, is not judged: it says the agent was gone, not that the target
-- was down. It is not retried elsewhere either, since every location goes
-- through the same tunnel.
ALTER TABLE runs DROP CONSTRAINT runs_error_cause_check,
  ADD CONSTRAINT runs_error_cause_check CHECK (error_cause IN ('check', 'platform', 'tunnel_offline')),
  -- The tunnel the run went through, and its name then, kept like the
  -- runner's after the job and the tunnel are gone.
  ADD COLUMN tunnel_id uuid,
  ADD COLUMN tunnel_name text;

-- Traffic is paged newest first, and a run reads its own job's.
ALTER TABLE tunnel_streams ADD COLUMN id uuid NOT NULL DEFAULT uuidv7();
CREATE UNIQUE INDEX tunnel_streams_page ON tunnel_streams (tunnel_id, id DESC);
CREATE INDEX tunnel_streams_job ON tunnel_streams (job_id);

-- A tunnel's offline alert goes, like a location's, to the organization's
-- platform alert channels or to its admins by email.
ALTER TABLE notifications DROP CONSTRAINT notifications_target,
  ADD CONSTRAINT notifications_target CHECK (
    channel_id IS NOT NULL OR event IN ('location.offline', 'location.recovered', 'runner.outdated', 'otlp.span',
                                        'tunnel.offline', 'tunnel.recovered'));
