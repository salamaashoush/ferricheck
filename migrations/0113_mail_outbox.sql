-- Email that is not an alert (address verification, invitations, password
-- resets, digests), queued in the transaction that decides to send it and
-- sent by whichever replica claims it: an SMTP outage delays it until it
-- expires rather than losing it. The message carries a link that works as
-- a credential, so it is sealed under the operator key and dropped once
-- sent or expired; the row keeps only who it was for and what happened.
CREATE TABLE mail_outbox (
  id uuid PRIMARY KEY DEFAULT uuidv7(),
  kind text NOT NULL CHECK (kind IN ('verify', 'invitation', 'reset', 'digest')),
  recipient text NOT NULL,
  message bytea,
  status text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'sent', 'expired')),
  attempts integer NOT NULL DEFAULT 0,
  last_error text,
  created_at timestamptz NOT NULL DEFAULT now(),
  next_attempt_at timestamptz NOT NULL DEFAULT now(),
  expires_at timestamptz NOT NULL,
  sent_at timestamptz,
  CHECK ((status = 'pending') = (message IS NOT NULL))
);

CREATE INDEX mail_outbox_due ON mail_outbox (next_attempt_at) WHERE status = 'pending';
