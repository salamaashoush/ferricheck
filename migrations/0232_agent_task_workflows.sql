-- Allow autonomous goal-driven browser workflow runs (`task`) and optional
-- JSON Schema structured-output contracts on `agent_runs`.

SET LOCAL lock_timeout = '5s';

ALTER TABLE agent_runs DROP CONSTRAINT IF EXISTS agent_runs_kind_check;
ALTER TABLE agent_runs
  ADD CONSTRAINT agent_runs_kind_check CHECK (kind IN ('author', 'incident', 'task')) NOT VALID;

ALTER TABLE agent_runs
  ADD COLUMN IF NOT EXISTS output_schema jsonb;
