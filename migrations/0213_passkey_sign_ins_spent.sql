-- Passkey sign-ins spent -----------------------------------------------------

-- A sign-in's state travels sealed in the client's cookie, so the server
-- keeps nothing when one starts. Finishing records its challenge here
-- until the state's expiry, before the answer is checked, so a state is
-- used once whether the answer passes or not.
CREATE TABLE passkey_sign_ins_spent (
  challenge  bytea PRIMARY KEY,
  expires_at timestamptz NOT NULL
);
CREATE INDEX passkey_sign_ins_spent_expiry ON passkey_sign_ins_spent (expires_at);
