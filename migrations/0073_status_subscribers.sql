-- What a page lets its readers subscribe with.
ALTER TABLE status_pages
  ADD COLUMN email_subscriptions boolean NOT NULL DEFAULT true,
  ADD COLUMN webhook_subscriptions boolean NOT NULL DEFAULT true,
  ADD COLUMN feeds boolean NOT NULL DEFAULT true;

-- Someone told about a page's reports, by email or webhook. Nothing is
-- sent until the address is confirmed (a link in an email, a test delivery
-- a webhook answers with 2xx). The token behind every manage and
-- unsubscribe link is kept sealed, so each message can carry it, and
-- hashed, to find the subscriber from a link.
CREATE TABLE status_subscribers (
  id             uuid PRIMARY KEY DEFAULT uuidv7(),
  page_id        uuid NOT NULL REFERENCES status_pages(id) ON DELETE CASCADE,
  kind           text NOT NULL CHECK (kind IN ('email', 'webhook')),
  email          text,
  -- Sealed: a webhook URL can carry a credential.
  webhook_url    bytea,
  -- What lists show of the webhook: its host and path, no query.
  webhook_label  text,
  webhook_secret bytea,
  all_components boolean NOT NULL DEFAULT true,
  token_hash     bytea NOT NULL UNIQUE,
  token_sealed   bytea NOT NULL,
  confirmed_at   timestamptz,
  -- Deliveries that gave up in a row; a webhook stops at ten.
  failures       integer NOT NULL DEFAULT 0,
  disabled_at    timestamptz,
  created_at     timestamptz NOT NULL DEFAULT now(),
  CHECK ((kind = 'email') = (email IS NOT NULL)),
  CHECK ((kind = 'webhook') = (webhook_url IS NOT NULL AND webhook_secret IS NOT NULL))
);
CREATE UNIQUE INDEX status_subscribers_email ON status_subscribers (page_id, lower(email)) WHERE kind = 'email';
CREATE INDEX status_subscribers_page ON status_subscribers (page_id, id DESC);

CREATE TABLE status_subscriber_components (
  subscriber_id uuid NOT NULL REFERENCES status_subscribers(id) ON DELETE CASCADE,
  component_id  uuid NOT NULL REFERENCES status_components(id) ON DELETE CASCADE,
  PRIMARY KEY (subscriber_id, component_id)
);

-- What is owed to each subscriber: a confirmation, or an update. Claimed
-- with FOR UPDATE SKIP LOCKED by every replica's delivery loop; its own
-- table rather than the alert outbox, since a page with thousands of
-- subscribers sends one row per reader at its own pace.
CREATE TABLE status_deliveries (
  id              uuid PRIMARY KEY DEFAULT uuidv7(),
  subscriber_id   uuid NOT NULL REFERENCES status_subscribers(id) ON DELETE CASCADE,
  kind            text NOT NULL CHECK (kind IN ('confirm', 'update')),
  update_id       uuid REFERENCES status_report_updates(id) ON DELETE CASCADE,
  status          text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'sent', 'failed')),
  attempts        smallint NOT NULL DEFAULT 0,
  next_attempt_at timestamptz NOT NULL DEFAULT now(),
  last_error      text,
  created_at      timestamptz NOT NULL DEFAULT now(),
  sent_at         timestamptz,
  CHECK ((kind = 'update') = (update_id IS NOT NULL))
);
CREATE INDEX status_deliveries_due ON status_deliveries (next_attempt_at) WHERE status = 'pending';
CREATE INDEX status_deliveries_update ON status_deliveries (update_id);
