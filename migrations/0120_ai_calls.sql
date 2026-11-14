-- Each model call the server made for an organization: what it read and
-- wrote and what that cost at list price, so usage can be shown and the
-- plan's monthly allowance enforced. A call that fell back after a refusal
-- has one row per model that ran.
CREATE TABLE ai_calls (
  id                 uuid PRIMARY KEY DEFAULT uuidv7(),
  org_id             uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  project_id         uuid REFERENCES projects(id) ON DELETE SET NULL,
  feature            text NOT NULL CHECK (feature IN ('draft', 'diagnosis')),
  -- The draft or the run the call was for.
  subject_id         uuid,
  model              text NOT NULL,
  input_tokens       bigint NOT NULL,
  output_tokens      bigint NOT NULL,
  cache_read_tokens  bigint NOT NULL,
  cache_write_tokens bigint NOT NULL,
  cost_micros        bigint NOT NULL,
  stop_reason        text,
  request_id         text,
  latency_ms         integer NOT NULL,
  at                 timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX ai_calls_org_at ON ai_calls (org_id, at);
