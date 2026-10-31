-- Every public pool serves every organization, so it requires a sandbox
-- for work that runs customer code, whatever path writes it. Two public
-- locations are exempt: the control plane's own (heartbeat checks, which
-- run no customer code), and `local`, the pool of `serve --embedded-runner`
-- in a single-binary install, whose runner shares the control plane's
-- process.
ALTER TABLE locations ADD CONSTRAINT locations_public_sandbox
  CHECK (org_id IS NOT NULL OR isolation = 'sandbox' OR slug = 'local'
         OR id = '00000000-0000-0000-0000-000000000001');

-- A replica whose embedded runner runs jobs in its own process: allowed
-- only while it is the install's one replica.
ALTER TABLE replicas ADD COLUMN runs_jobs boolean NOT NULL DEFAULT false;
