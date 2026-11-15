-- A person's phone number for pages by SMS and voice call, proved by a
-- code sent to it. A number is one account's once proved, so a reply from
-- it names its sender. Twilio stops texting a number that sent STOP and
-- says so; until it sends START, pages to it are not texted.
CREATE TABLE phone_numbers (
  user_id          uuid PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
  number           text NOT NULL CHECK (number ~ '^\+[1-9][0-9]{6,14}$'),
  verified_at      timestamptz,
  code_hash        bytea,
  code_expires_at  timestamptz,
  code_attempts    smallint NOT NULL DEFAULT 0,
  opted_out_at     timestamptz,
  created_at       timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX phone_numbers_verified ON phone_numbers (number) WHERE verified_at IS NOT NULL;

ALTER TABLE notification_rules DROP CONSTRAINT notification_rules_method_check;
ALTER TABLE notification_rules ADD CONSTRAINT notification_rules_method_check
  CHECK (method IN ('email', 'push', 'sms', 'voice'));
ALTER TABLE notifications DROP CONSTRAINT notifications_method_check;
ALTER TABLE notifications ADD CONSTRAINT notifications_method_check
  CHECK (method IN ('email', 'push', 'sms', 'voice'));

-- Each text or call a page became: the provider's id, which its status
-- callbacks name, the status they last reported, and the code a reply
-- acknowledges the incident with.
CREATE TABLE phone_pages (
  id               uuid PRIMARY KEY DEFAULT uuidv7(),
  notification_id  uuid NOT NULL UNIQUE REFERENCES notifications(id) ON DELETE CASCADE,
  org_id           uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  incident_id      uuid NOT NULL REFERENCES incidents(id) ON DELETE CASCADE,
  user_id          uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  kind             text NOT NULL CHECK (kind IN ('sms', 'voice')),
  number           text NOT NULL,
  ack_code         text NOT NULL CHECK (ack_code ~ '^[0-9]{4}$'),
  sid              text UNIQUE,
  status           text NOT NULL DEFAULT 'queued',
  error_code       text,
  created_at       timestamptz NOT NULL DEFAULT now(),
  updated_at       timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX phone_pages_person ON phone_pages (user_id, created_at DESC);

-- Texts and calls each organization's pages made in a calendar month (UTC),
-- against its plan's allowance.
CREATE TABLE phone_usage (
  org_id  uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  month   date NOT NULL,
  pages   integer NOT NULL DEFAULT 0,
  PRIMARY KEY (org_id, month)
);

-- Acknowledging by a reply or a key pressed in a call is audited as the
-- phone's.
ALTER TABLE audit_log DROP CONSTRAINT audit_log_auth_method_check;
ALTER TABLE audit_log ADD CONSTRAINT audit_log_auth_method_check
  CHECK (auth_method IN ('session', 'api_key', 'mcp', 'password', 'github', 'google', 'sso', 'scim', 'system', 'oidc',
                         'link', 'inbound', 'share_link', 'phone'));
