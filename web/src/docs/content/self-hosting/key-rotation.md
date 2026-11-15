---
summary: Rotate the operator key that wraps every organization's data key.
---

The operator key wraps each organization's data key, the web push signing
key and TOTP secrets; values are sealed under the data keys, so rotating
the operator key rewraps a few rows per organization and touches no
value. As drilled on a scratch database:

1. Make a key: `openssl rand -base64 32`. Store it beside the current one.
2. **First deploy**: add the new key to `FERRICHECK_SECRET_KEYS_PREVIOUS` on
   every replica and on the migration (the Helm Secret's
   `secret-keys-previous`, or `.env` in the compose directory). Every
   replica can now open what the new key will wrap. Wait for the rollout to
   finish.
3. **Second deploy**: make the new key `FERRICHECK_SECRET_KEY` and the old
   one `FERRICHECK_SECRET_KEYS_PREVIOUS`. Each replica rewraps data keys,
   TOTP secrets and push keys under the new key every 15 seconds; in the
   drill one rewrap pass did it.
4. Run `ferricheck-server keys status` with the new key (it reads `DATABASE_URL`,
   `FERRICHECK_SECRET_KEY` and `FERRICHECK_SECRET_KEYS_PREVIOUS`). When it
   says "Nothing is under an earlier operator key", remove the old key from
   `FERRICHECK_SECRET_KEYS_PREVIOUS` in a third deploy.
5. Keep the old key with the backups taken before step 3.

A replica missing a key that still wraps a data key fails `/readyz`, so a
deploy that forgets one stops at its first pod instead of failing runs.
Rewrapping that makes no progress for ten minutes alerts the operator
(Watching ferricheck itself).

An organization's own data key is rotated by its admins (Settings, Data,
Encryption, or `POST /api/v1/orgs/{org}/encryption/rotate`): new values are
sealed under the new key at once, and the old key's values move in the
background before it is deleted.
