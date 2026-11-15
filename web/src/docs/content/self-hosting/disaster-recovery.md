---
summary: Bring an install back after losing a region, a database or its keys.
---

What each failure loses, and what brings it back:

- **A control plane replica**: nothing. The others take its background
  work at once (it is all claimed with `FOR UPDATE SKIP LOCKED`), runners
  and tunnel agents reconnect through the balancer, and a browser session
  it relayed reconnects through another replica.
- **Every replica**: no checks run and no alerts go out while they are down;
  scheduled runs that fall due meanwhile are recorded as not run (not
  judged). Nothing stored is lost.
- **A runner or a pool's runners**: its jobs' leases lapse after 90 seconds
  and the work goes to another runner, at most three times. A location
  without runners alerts its organization.
- **The artifact store**: runs keep running and are judged; their files
  are not kept until the store is back.
- **Postgres**: everything since the last recoverable point. With WAL
  archiving that is seconds; with nightly dumps alone, a day.
- **The operator key**: every secret. Variables, channel credentials, store
  credentials and TOTP secrets must be entered again; nothing else is lost.

Bring things back in this order:

1. Postgres, restored to the latest point (above), with the operator keys
   that opened it.
2. The artifact store, or an empty bucket in its place.
3. The migration (`ferricheck-server migrate`, the Helm hook or the compose
   `migrate` service), then the control plane replicas. Wait for `/readyz`.
4. The web app and the proxy in front of it.
5. Runners and tunnel agents. They register again with their keys; scale
   public pools back to their warm floor first.
6. Check that the platform's own alerts have cleared (Watching ferricheck
   itself): the scheduler caught up, every public pool has runners and the
   queue drains.

On the Hetzner setup, steps 1 and 2 are `ferricheck-host restore-db` and
`restore-files`, and the rest follows from `ferricheck-host up`
([Deploy on Hetzner, Restoring](/docs/self-hosting/hetzner#restoring)).
