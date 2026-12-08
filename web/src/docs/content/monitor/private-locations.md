---
summary: Run checks from inside your own network with runners that only connect out.
---

A private location is a set of runners you run; they only call out to the
control plane, over HTTPS, so nothing needs to be opened inbound.

1. Create the location under Settings, Locations. Its Add a runner page
   creates a location key (`fcl_`, shown once) and shows the commands for
   Docker, Compose, Kubernetes, a Linux service and the binary with it
   filled in, then names the runner that joins with it. Set
   `FERRICHECK_RUNNER_IMAGE` on the control plane (for example
   `ghcr.io/salamaashoush/ferricheck-runner:0.1.0`) so those commands name your
   runner image, and `FERRICHECK_SANDBOX_IMAGE` so a sandboxed location's
   commands carry the job image (`ghcr.io/salamaashoush/ferricheck-job`).
2. Install the operator runner binary (`curl -fsSL https://raw.githubusercontent.com/salamaashoush/ferricheck/main/install.sh | sh -s -- --bin ferricheck-runner`) or run the `ghcr.io/salamaashoush/ferricheck-runner` container where it can reach the services to watch, as many as you like with one key:

   ```bash
   FERRICHECK_URL=https://ferricheck.example.com \
   FERRICHECK_LOCATION_KEY=fcl_... \
   FERRICHECK_RUNNER_WORK_DIR=/var/lib/ferricheck \
   FERRICHECK_ALLOW_PRIVATE_TARGETS=true \
   FERRICHECK_RUNNER_LISTEN=0.0.0.0:9465 \
   ferricheck-runner run
   ```

   Each process registers as a runner of its own, named after its host
   (`FERRICHECK_RUNNER_NAME` overrides it), and keeps an `instance` id in
   its work directory, so a restart is the same runner and a fresh machine
   or pod a new one. Give each process its own work directory. Runners
   that registered and stay offline for 7 days are removed
   (`FERRICHECK_RUNNER_PRUNE_DAYS` on the control plane).

3. Rotate a key without stopping anything: create a second key on the
   location's Keys tab, roll it out, then revoke the first. Revoking always
   stops new registrations; "Also remove the runners that joined with it",
   on by default, ends their sessions too, which a leaked key calls for. A
   removed runner is told `410 Gone` and its process exits; whatever
   restarts it registers again only with a key that still works.
4. Stop a runner gracefully with SIGTERM: it finishes its jobs (for up to
   two minutes) and says goodbye, so it reads Disconnected rather than
   Lost. "Drain and stop" on its menu does the same from the control plane
   and waits for every job, for upgrades and scaling in. Give Kubernetes a
   `terminationGracePeriodSeconds` longer than two minutes, and `docker
   stop` a `-t` to match.

   A runner added by hand with an `fcr_` token before keys keeps working
   as it did, every process started with the token sharing one runner, and
   is never pruned. `POST /api/v1/orgs/{org}/locations/{id}/runners` still
   makes one and is deprecated.

5. Point your platform's probes at it: `/healthz` answers 200 while the
   runner's claim loop is turning (a liveness probe), `/readyz` while the
   control plane has answered a claim or heartbeat in the last two minutes
   (a readiness probe). `/metrics` is Prometheus text:
   `ferricheck_runner_queued_jobs` (jobs due at the location that no runner
   has taken, up to 1,000, the gauge to autoscale on),
   `ferricheck_runner_running_jobs`,
   `ferricheck_runner_slots`, `ferricheck_runner_running_browsers`,
   `ferricheck_runner_browser_slots`,
   `ferricheck_runner_last_poll_timestamp_seconds`,
   `ferricheck_runner_claim_failures_total`, and `ferricheck_runner_info` and
   `ferricheck_runner_browser_info` with the versions as labels. Like the
   control plane's, these are unauthenticated; keep the port off the
   internet.
6. Keep it to the projects that belong there. A location inside a
   production network should not run every team's code, so its Settings
   tab has Projects: every project (the default), or chosen ones. A
   project left out does not list the location, its checks, tests, suite
   runs, sessions and deploys naming it are refused with the location's
   name, and the location's runners are never offered its work, even work
   queued there some other way, which is settled as not run after 30
   seconds with why. Leaving out a project whose checks run there is
   refused with `409`, naming each project and its checks there; once it
   goes through, that project's work waiting or running there is called
   off. A deleted project keeps its place in the grant until it is purged,
   so a restore within 30 days brings it back as it was. Shared locations
   run every project's work.
