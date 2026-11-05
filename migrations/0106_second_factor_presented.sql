-- Whether a second factor (a TOTP or recovery code) was presented in the
-- session, or in the session that consented to a grant. Having one enrolled
-- is not enough: an SSO sign-in never asks for it, and only the
-- organization whose provider vouched for a session (sso_org_id) takes the
-- provider's word in its place.
ALTER TABLE sessions ADD COLUMN second_factor boolean NOT NULL DEFAULT false;
ALTER TABLE oauth_grants ADD COLUMN second_factor boolean NOT NULL DEFAULT false;

-- A password or social sign-in of an account with TOTP on had to answer a
-- challenge, and turning TOTP on signed out every other session after a
-- code was given in the one left, so those sessions presented a factor. An
-- SSO session presented none. A grant's consenting session is not known, so
-- grants start without one and are held to the policy until reconnected.
UPDATE sessions s SET second_factor = true
FROM users u
WHERE u.id = s.user_id AND s.method <> 'sso' AND u.totp_enabled_at IS NOT NULL;
