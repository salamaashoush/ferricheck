-- An organization's policy for connected agents, held to at consent and at
-- every use of a token: whether agents may connect at all, the most scope
-- one may hold (NULL leaves it to each person's role), and, once limited,
-- which clients may connect, by the host serving a Client ID Metadata
-- Document or by client id.
ALTER TABLE organizations
  ADD COLUMN agents_allowed        boolean NOT NULL DEFAULT true,
  ADD COLUMN agent_scopes          text[],
  ADD COLUMN agent_clients_limited boolean NOT NULL DEFAULT false,
  ADD COLUMN agent_client_hosts    text[] NOT NULL DEFAULT '{}',
  ADD COLUMN agent_client_ids      text[] NOT NULL DEFAULT '{}';
