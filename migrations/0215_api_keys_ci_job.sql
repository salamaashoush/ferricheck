-- The CI job a token was exchanged for ---------------------------------------

SET LOCAL lock_timeout = '5s';

-- A CI job exchanges its OIDC id token again whenever the last one ran out,
-- each time for a new key. What a run opens (its tunnel, its browser
-- sessions) belongs to the job, not to one of those keys: `ci_job` names
-- the job run under its trust policy (`federation::ci_job`), the same for
-- every token that job exchanges. Tokens exchanged before this have none,
-- and stay their own key's alone until they expire.
ALTER TABLE api_keys ADD COLUMN ci_job uuid;
