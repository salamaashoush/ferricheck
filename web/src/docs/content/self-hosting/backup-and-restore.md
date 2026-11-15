---
summary: Back up Postgres, the artifact store and the operator keys, and restore them.
---

Three things hold ferricheck's state, and a restore needs all three to
agree:

- **Postgres**: every organization, check, run, incident and sealed secret.
- **The artifact store** (`FERRICHECK_STORAGE`): traces, videos,
  screenshots, suite files and visual baselines. Runs and their verdicts
  live in Postgres; an artifact lost leaves its run without the file.
- **The operator keys** (`FERRICHECK_SECRET_KEY`, and
  `FERRICHECK_SECRET_KEYS_PREVIOUS` during a rotation). Every organization's
  data key is wrapped under one, so a database restored without the key
  that wrapped it holds secrets nothing can open.

`deploy/hetzner` does all three for the compose stack, with pgBackRest
and restic to a Storage Box, and drills the restore
([Deploy on Hetzner, Backups](/docs/self-hosting/hetzner#backups)).

## Postgres

Run Postgres with continuous WAL archiving and take a base backup daily, so
it can be restored to any moment (point-in-time recovery). A managed
database (RDS, Cloud SQL, Azure) does this when its backups are on; on
your own servers use pgBackRest or WAL-G, or `archive_command` as below.
Add a nightly logical dump on top: it restores into any Postgres 18, and is
what you hand to a fresh cluster.

Point-in-time recovery, as drilled on a scratch server (Postgres 18,
`wal_level=replica`, `archive_mode=on`,
`archive_command='test ! -f /archive/%f && cp %p /archive/%f'`,
`archive_timeout=5`). A base backup was taken, a check was created, the
target time noted, and the check deleted through the API:

```bash
pg_basebackup -U ferricheck -D /var/lib/postgresql/base --checkpoint=fast --wal-method=none
# stop the server, then on the base backup:
touch /var/lib/postgresql/base/recovery.signal
postgres -D /var/lib/postgresql/base \
  -c "restore_command=cp /archive/%f %p" \
  -c "recovery_target_time=2026-10-31 21:38:05+00" \
  -c recovery_target_action=promote
```

Postgres logged `starting point-in-time recovery to 2026-10-31 21:38:05+00`,
`recovery stopping before commit of transaction 919` (the delete) and
`selected new timeline ID: 2`, and the control plane started on it listed
the deleted check again.

A logical dump and restore, as drilled into a new database:

```bash
pg_dump -U ferricheck --format=custom --file=ferricheck.dump ferricheck
createdb -U ferricheck ferricheck_restored
pg_restore -U ferricheck --no-owner --exit-on-error --dbname=ferricheck_restored ferricheck.dump
```

The drill's database held an organization, a secret variable (an API key)
and an HTTP check that sends it. A control plane started on the restored
database with the same `FERRICHECK_SECRET_KEY` answered `/readyz` ready and
the check passed, so the secret was opened; started with another key it
answered `503` ("a data key is wrapped under an operator key this replica
lacks"). Restore into a new database rather than over the old one, point
`DATABASE_URL` at it, and start the control plane: it applies any
migrations the dump predates.

Keep backups in another account or region than the database, encrypted,
for at least as long as `FERRICHECK_RETENTION_DAYS`. Practise the restore
each quarter; a backup never restored is a hope.

## The artifact store

On S3 or a compatible store, turn on bucket versioning with a lifecycle rule
expiring noncurrent versions after 30 days, and replicate the bucket to a
second region for a disaster. With `file://` storage, back up the directory
with the database's schedule. ferricheck deletes artifacts as runs age out,
so a restored database pointing at an older bucket only lacks files for
runs newer than the bucket's copy; their runs say the file is missing.

## The operator keys

Keep `FERRICHECK_SECRET_KEY` and any previous keys in a secret manager
(Vault, AWS Secrets Manager, a sealed Kubernetes Secret) apart from the
database backups, and record which backup each key opens: a backup taken
before a rotation needs the key that was active then. `ferricheck-server
keys status` lists the operator keys data keys are wrapped under, by their
8-byte id. The Helm chart keeps a Secret it made when the release is
uninstalled; one of your own (`secrets.existingSecret`) is never touched.
