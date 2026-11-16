-- The agent's model cost past a plan's credit is billed through a second
-- Stripe meter, in cents of model cost.
--
-- Each model call made with ferricheck's key records the part of its cost
-- that fell past the credit (`overage_micros`), when the organization's
-- subscription bills that; the hour's close hands those calls to billing
-- once (`overage_reported`), as an outbox row on the agent meter.
ALTER TABLE ai_calls
  ADD COLUMN overage_micros bigint NOT NULL DEFAULT 0 CHECK (overage_micros >= 0),
  ADD COLUMN overage_reported boolean NOT NULL DEFAULT false;
CREATE INDEX ai_calls_overage_due ON ai_calls (at) WHERE overage_micros > 0 AND NOT overage_reported;

-- The usage outbox carries one row per organization, hour and meter:
-- browser seconds on the browser meter, model cost in millionths of a
-- dollar on the agent meter.
ALTER TABLE billing_usage_reports
  ADD COLUMN meter text NOT NULL DEFAULT 'browser' CHECK (meter IN ('browser', 'agent')),
  ADD COLUMN micros bigint NOT NULL DEFAULT 0,
  ALTER COLUMN seconds SET DEFAULT 0;
ALTER TABLE billing_usage_reports DROP CONSTRAINT billing_usage_reports_seconds_check;
ALTER TABLE billing_usage_reports
  ADD CONSTRAINT billing_usage_reports_quantity CHECK (
    (meter = 'browser' AND seconds > 0 AND micros = 0) OR (meter = 'agent' AND micros > 0 AND seconds = 0));
ALTER TABLE billing_usage_reports DROP CONSTRAINT billing_usage_reports_pkey;
ALTER TABLE billing_usage_reports ADD PRIMARY KEY (org_id, hour, meter);

-- The subscription carries the agent's usage price, so its cost past the
-- credit can be billed rather than stopped.
ALTER TABLE organizations ADD COLUMN billing_agent_metered boolean NOT NULL DEFAULT false;

-- What the agent writes on an incident's timeline names its run, so the
-- timeline says the agent wrote it.
ALTER TABLE incident_events ADD COLUMN agent_run_id uuid;
