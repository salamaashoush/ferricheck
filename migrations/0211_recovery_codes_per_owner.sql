-- contract: network_recovery_codes came in 0201, which no release has
-- shipped, so no replica of an earlier release reads it.

-- Recovery codes per owner ---------------------------------------------------

SET LOCAL lock_timeout = '5s';

-- Each owner holds a network recovery code of their own. A list naming any
-- network is in force only while a current owner holds one: saving it, and
-- every change that ends someone's ownership, is refused otherwise.
DELETE FROM network_recovery_codes WHERE issued_to IS NULL;
ALTER TABLE network_recovery_codes
  DROP CONSTRAINT network_recovery_codes_pkey,
  DROP CONSTRAINT network_recovery_codes_issued_to_fkey,
  ALTER COLUMN issued_to SET NOT NULL,
  ADD PRIMARY KEY (org_id, issued_to),
  ADD CONSTRAINT network_recovery_codes_issued_to_fkey FOREIGN KEY (issued_to) REFERENCES users (id) ON DELETE CASCADE;
