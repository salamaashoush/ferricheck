-- The agent grant a connect URL was minted through ---------------------------------

-- A connect URL is checked against whoever minted it each time it connects,
-- so a person who left, a key revoked or an agent whose grant was revoked
-- stops driving the session; for an agent that takes its grant.
ALTER TABLE browser_session_tokens
  ADD COLUMN agent_grant_id uuid REFERENCES oauth_grants(id) ON DELETE CASCADE;
