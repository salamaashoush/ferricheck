-- A browser check recorded by hand: a person drives a headless browser on a
-- runner at one of the organization's locations from the web app, and the
-- runner's recorder turns what they did into a spec.
CREATE TABLE recordings (
  id             uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id         uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id     uuid NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
  location_id    uuid NOT NULL REFERENCES locations(id) ON DELETE CASCADE,
  url            text NOT NULL,
  device         text,
  viewport       jsonb,
  status         text NOT NULL DEFAULT 'queued'
                 CHECK (status IN ('queued', 'starting', 'recording', 'finished', 'failed', 'cancelled')),
  ended_reason   text CHECK (ended_reason IN ('stopped', 'time_limit', 'idle', 'error', 'cancelled', 'runner_lost', 'no_runner')),
  error          text,
  spec           text,
  -- ferridriver's recorded actions, in order, once it ended.
  actions        jsonb NOT NULL DEFAULT '[]',
  max_seconds    integer NOT NULL,
  idle_seconds   integer NOT NULL,
  -- Set by the person; the runner stops the recording when it sees it.
  stop_requested_at timestamptz,
  -- The replica holding the runner's socket, where the web app's sockets
  -- meet it, and the address other replicas reach it at.
  relay_replica  uuid,
  relay_url      text,
  created_by     uuid REFERENCES users(id) ON DELETE SET NULL,
  created_at     timestamptz NOT NULL DEFAULT now(),
  started_at     timestamptz,
  ended_at       timestamptz
);
CREATE INDEX recordings_org ON recordings (org_id, id DESC);
CREATE INDEX recordings_ended ON recordings (ended_at) WHERE ended_at IS NOT NULL;

ALTER TABLE jobs ADD COLUMN recording_id uuid REFERENCES recordings(id) ON DELETE CASCADE;
ALTER TABLE jobs DROP CONSTRAINT jobs_kind_check;
ALTER TABLE jobs ADD CONSTRAINT jobs_kind_check CHECK (kind IN ('run', 'trial', 'explore', 'recording'));
