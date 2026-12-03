-- Tunnel and browser/emulation options for built-in agent runs.
ALTER TABLE agent_runs
  ADD COLUMN tunnel_id uuid REFERENCES tunnels(id) ON DELETE SET NULL,
  ADD COLUMN session_options jsonb NOT NULL DEFAULT '{}'::jsonb;
