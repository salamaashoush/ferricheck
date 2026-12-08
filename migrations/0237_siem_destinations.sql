-- Expand `audit_destinations.kind` to allow enterprise SIEM destinations
-- (`webhook`, `datadog`, `elastic`) alongside `s3` and `splunk`.

SET LOCAL lock_timeout = '5s';

ALTER TABLE audit_destinations DROP CONSTRAINT IF EXISTS audit_destinations_kind_check;
ALTER TABLE audit_destinations
  ADD CONSTRAINT audit_destinations_kind_check
  CHECK (kind IN ('s3', 'splunk', 'webhook', 'datadog', 'elastic')) NOT VALID;
ALTER TABLE audit_destinations VALIDATE CONSTRAINT audit_destinations_kind_check;
