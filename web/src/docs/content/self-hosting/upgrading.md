---
summary: Upgrade the control plane and runners without downtime, migrations first.
---

Upgrade the control plane before runners, one replica at a time. The
migration runs first: the Helm chart's pre-upgrade Job, the compose
`migrate` service, or `ferricheck-server migrate`. While the rollout lasts, the
replicas of the release before run on the new schema. So every migration
follows **expand, then contract**:

- A migration may add tables, columns that are nullable or have a default,
  indexes (`CREATE INDEX CONCURRENTLY` on a large table), constraints the
  previous release's writes already satisfy, and functions and triggers
  that leave its reads and writes working.
- Removing or reshaping anything the previous release reads or writes
  (dropping or renaming a table or column, changing a column's type, making
  one required) waits for the next release, once no running code uses it.
  Such a migration starts with a `-- contract:` comment saying which
  release stopped using what it removes.
- Moving data happens in the release that reads both shapes, in batches
  small enough to hold no long lock.

`migration_policy` in `ferricheck-server` (part of `just test`) fails when a
migration contracts without that comment. The migrations written before
the first release that contract (0020, 0023, 0026, 0036, 0038, 0039, 0042,
0043, 0044, 0049, 0050, 0080, 0083, 0085 to 0089, 0092 to 0095 and 0097)
are listed as such: every install starts from an empty schema, so none of
them ever runs beside an older release's replicas. Every other migration in
the tree only expands.

Each replica also applies pending migrations when it starts, under the
migrator's lock, so a replica started before the migration finished waits
for it rather than running on half a schema. A replica of the release
before, restarted while the rollout lasts or started again to roll back,
runs on the newer schema: it logs that the database was migrated by a
later release and starts, rather than refusing. Rolling back is therefore
the upgrade again with the previous version; the schema stays as the newer
release left it.

## Upgrading runners

Upgrade the control plane first. A runner speaking an older runner
protocol than the control plane's (5) is refused every job: register,
claim and heartbeat answer `426 Upgrade Required`, naming the protocol it
speaks and the one it needs, and it stops. A runner of the current
protocol that is older than the control plane reads Outdated beside its
status and keeps working; the location page offers the commands to
upgrade, one runner at a time.

To stop old runners taking work, set `FERRICHECK_MIN_RUNNER_VERSION` on
the control plane, such as `0.9.0`. Runners older than it are answered
`426 Upgrade Required` on register and claim, with the minimum and how to
upgrade. Such a runner logs that one line, finishes the jobs it holds,
says goodbye and exits non-zero, rather than retrying; it reads
Unsupported on its location and runner pages until it is upgraded and
started again with the same work directory, when it is the same runner.
Leave it unset unless you mean it: a refused runner at a private location
stops that customer's monitoring.

A runner from before suite listings advertises no `listing` jobs, so
`run_suite_files` needs a location with an upgraded runner; suite runs
themselves are unaffected.
