-- contract: no release has shipped, so the plan column is replaced outright
-- rather than expanded first. A deployment built before this one must stop
-- its replicas before migrating: they write organizations.plan, which is
-- now computed.

-- An organization's plan is what an operator assigned it, else what its
-- Stripe subscription pays for, else Free. Nothing writes the plan itself,
-- so no path can set one neither of them stands behind.
ALTER TABLE organizations
  ADD COLUMN assigned_plan text CHECK (assigned_plan IN ('pro', 'team', 'enterprise')),
  ADD COLUMN billing_plan text CHECK (billing_plan IN ('pro', 'team')),
  -- The subscription's current period, as Stripe last reported it; a
  -- trial is a period of its own.
  ADD COLUMN billing_period_start timestamptz,
  ADD COLUMN billing_period_end timestamptz,
  ADD COLUMN billing_trial_end timestamptz,
  -- When the subscription ends if it was cancelled at the period's end.
  ADD COLUMN billing_cancel_at timestamptz,
  -- When the subscription began and, once it has ended, when: only hours
  -- wholly inside it are reported.
  ADD COLUMN billing_usage_from timestamptz,
  ADD COLUMN billing_usage_until timestamptz,
  -- From when usage is billed: the subscription's start, or its trial's
  -- end when that is later. Only hours that begin at or after it are
  -- reported, so nothing used during a trial is ever billed.
  ADD COLUMN billing_billable_from timestamptz,
  ADD COLUMN billing_past_due_since timestamptz,
  -- The most usage beyond the included minutes may cost in one period, in
  -- the price's minor units; none when null.
  ADD COLUMN spend_limit_cents bigint CHECK (spend_limit_cents >= 0),
  -- Set by the meter while browser work on public locations is refused:
  -- until the period that used up its allowance or reached its limit ends.
  ADD COLUMN browser_blocked_until timestamptz,
  ADD COLUMN browser_block_reason text
    CHECK (browser_block_reason IN ('allowance', 'trial_allowance', 'spend_limit')),
  ADD CHECK ((browser_blocked_until IS NULL) = (browser_block_reason IS NULL));

UPDATE organizations SET billing_plan = 'team', billing_usage_from = now(), billing_billable_from = now()
  WHERE plan = 'team' AND stripe_subscription_id IS NOT NULL;
UPDATE organizations SET assigned_plan = plan
  WHERE plan IN ('team', 'enterprise') AND billing_plan IS NULL;

ALTER TABLE organizations DROP COLUMN plan;
ALTER TABLE organizations
  ADD COLUMN plan text GENERATED ALWAYS AS (coalesce(assigned_plan, billing_plan, 'free')) STORED NOT NULL;

-- How much of each row's worker time the hour's close has already handed
-- to billing. Time a long job adds to an hour after it closed is above the
-- mark, so the next close picks it up and none is reported twice.
ALTER TABLE usage_hourly ADD COLUMN reported_ms bigint NOT NULL DEFAULT 0;
UPDATE usage_hourly SET reported_ms = worker_ms;
CREATE INDEX usage_hourly_unreported ON usage_hourly (hour)
  WHERE public AND browser <> '' AND worker_ms > reported_ms;

-- Browser time to report to Stripe: one row per organization and closed
-- hour, written by the close and sent once by whichever replica claims it.
-- No foreign key: a report outlives its organization until it is sent.
CREATE TABLE billing_usage_reports (
  org_id          uuid NOT NULL,
  hour            timestamptz NOT NULL,
  seconds         bigint NOT NULL CHECK (seconds > 0),
  customer        text NOT NULL,
  status          text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'sent', 'rejected')),
  attempts        integer NOT NULL DEFAULT 0,
  -- Raised when Stripe replays a failure it kept for the idempotency key,
  -- so the next attempt is not answered from the same record.
  key_generation  integer NOT NULL DEFAULT 0,
  next_attempt_at timestamptz NOT NULL DEFAULT now(),
  last_error      text,
  created_at      timestamptz NOT NULL DEFAULT now(),
  sent_at         timestamptz,
  PRIMARY KEY (org_id, hour)
);
CREATE INDEX billing_usage_reports_due ON billing_usage_reports (next_attempt_at) WHERE status = 'pending';
CREATE INDEX billing_usage_reports_rejected ON billing_usage_reports (hour) WHERE status = 'rejected';

-- Subscriptions to cancel in Stripe because their organization was
-- deleted. No foreign key: the cancellation outlives the organization's
-- rows and is retried until Stripe has done it.
CREATE TABLE billing_cancellations (
  subscription    text PRIMARY KEY,
  org_id          uuid NOT NULL,
  status          text NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'done', 'rejected')),
  attempts        integer NOT NULL DEFAULT 0,
  next_attempt_at timestamptz NOT NULL DEFAULT now(),
  last_error      text,
  requested_at    timestamptz NOT NULL DEFAULT now(),
  done_at         timestamptz
);
CREATE INDEX billing_cancellations_due ON billing_cancellations (next_attempt_at) WHERE status = 'pending';

-- The pace every replica sends reports at, shared so that all of them slow
-- down when Stripe says one was too fast.
CREATE TABLE billing_pacing (
  id             boolean PRIMARY KEY DEFAULT true CHECK (id),
  interval_ms    integer NOT NULL DEFAULT 100 CHECK (interval_ms > 0),
  next_send_at   timestamptz NOT NULL DEFAULT now(),
  limited_at     timestamptz,
  limited_reason text
);
INSERT INTO billing_pacing DEFAULT VALUES;

-- What an organization's billing contacts were told in a period, so each
-- threshold is told once.
CREATE TABLE billing_notices (
  org_id       uuid NOT NULL REFERENCES organizations(id) ON DELETE CASCADE,
  period_start timestamptz NOT NULL,
  kind         text NOT NULL,
  sent_at      timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (org_id, period_start, kind)
);

ALTER TABLE mail_outbox DROP CONSTRAINT mail_outbox_kind_check;
ALTER TABLE mail_outbox ADD CONSTRAINT mail_outbox_kind_check
  CHECK (kind IN ('verify', 'invitation', 'reset', 'digest', 'billing'));
