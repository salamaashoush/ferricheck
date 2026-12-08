---
summary: Slots, the queue, autoscaling, sandboxes, proxies and certificates for a location's runners.
---

A runner tells the control plane what it can do on every claim and
heartbeat, and the Locations page shows it: the browsers that launched
(each is started once when the runner starts, and hourly; one that would
not start is tried again within seconds), its OS and
architecture, how many of its job and browser slots are busy, and its
labels. It is offered only work it can start now, so a runner with every
browser slot busy takes HTTP work but no browser checks until one frees.

- `FERRICHECK_RUNNER_LABELS=gpu,region:eu` labels a runner: lowercase
  letters, digits and `:._-/`, at most 32; a location key's labels are
  added to those of every runner joining with it. Work that asks for
  labels goes only to runners carrying all of them. A check asks for them
  under Runner labels in its form (`runnerLabels` in the API and a deploy
  file), for one location whose runners sit in networks that reach
  different targets; suite runs ask with `ferricheck run --label`. The
  form says when no runner at a chosen location carries them.
- A location's Concurrency setting (`maxRunning`) caps the jobs its
  runners hold at once, for targets that cannot take more. Work past it
  waits in the queue, marked as held by the cap. The claim reads the count
  without locking the location, so two runners asking at the same moment
  may pass it by one claim's batch; a hard limit would make every claim at
  a busy location wait on the others.
- Work is taken in priority order: scheduled runs and their retries first,
  then work a person waits on (Run now, tests, browser sessions, the agent's browser), then runs
  triggered through the API from CI. Within a priority the organization with
  the fewest jobs running at the location goes first, so one tenant's burst
  shares a public location with everyone's monitors.
- A scheduled run that no runner starts within the check's interval is
  skipped and recorded as not run (shown as not judged), rather than run
  late; the next one is queued on time.
- Work that no runner at its location can run, such as a Firefox check
  where every runner reports only Chromium, is settled 30 seconds after it
  falls due with what it needs, rather than waiting until it expires. The
  30 seconds also run from the last time a runner there changed what it
  says it can do, so a runner restarting, or whose browser failed to launch
  once, has them to find its browsers.
- A runner killed outright leaves the browsers of its jobs running; the
  next runner to start on the machine, as the same user, ends them, with
  whatever work directory either was given.
- A job taken away while it runs (its check deleted, its session
  ended) stops within seconds: the runner's heartbeat hears at once and
  the runner asks ferridriver to stop, killing it after five seconds.
- A runner that loses touch keeps its jobs for 90 seconds; work is handed
  to another runner at most three times, and that never spends one of the
  check's retries.
- Artifacts upload as streams, four at a time. With `s3://` storage the
  runner puts them straight into the bucket through presigned URLs, so
  runners need to reach the bucket; one that cannot falls back to streaming
  through the control plane. A file over 512 MiB is not kept, and the run
  says so.

`GET /api/v1/orgs/{org}/locations/{id}/queue` lists due work waiting at a
location by what it needs (kind, resource, browser, labels, isolation,
priority), with how long the oldest has waited and whether any runner
there can run it. The control plane's `/metrics` has the same as
`ferricheck_queue_depth{location,kind,resource,browser,labels,isolation,priority}`,
the gauge to autoscale a pool on, beside `ferricheck_offers_expired_total`
(offers a runner did not acknowledge in time) and
`ferricheck_jobs_unrunnable_total`.

## Autoscaling a pool

`GET /api/v1/orgs/{org}/locations/{id}/signals` is what an autoscaler
polls for one pool, named by its ID or its slug as every location route
is:

```json
{
  "poolId": "…",
  "slug": "eu-pool",
  "public": false,
  "workers": 3,
  "slots": { "cpu": { "free": 2, "total": 24 }, "browser": { "free": 1, "total": 12 } },
  "queued": 40,
  "offered": 2,
  "running": 21,
  "unsatisfiable": 5,
  "oldestQueuedSeconds": 74,
  "desiredMinimum": 2,
  "desiredWorkers": 8,
  "requirements": [
    {
      "kind": "suite",
      "resource": "browser",
      "browser": "chromium",
      "labels": [],
      "isolation": "process",
      "queued": 35,
      "offered": 2,
      "running": 20,
      "oldestQueuedSeconds": 74,
      "workers": 3,
      "freeSlots": 1,
      "unsatisfiable": 0,
      "scalable": true
    }
  ]
}
```

- `workers` and `slots` count the runners that called in within two
  minutes. Per requirement (kind, resource, browser, labels, isolation),
  `workers` and `freeSlots` count only those that can run it, and
  `unsatisfiable` the queued work none of them can.
- `desiredWorkers` is the number to scale to: the running, offered and
  queued work divided by the slots a worker of this pool usually has,
  rounded up, and never below `desiredMinimum`. Work no runner of the pool
  has ever been able to run (a browser none has, labels none carries) is
  left out, since more of the same runners would not take it either.
- `desiredMinimum` comes from the pool's minimum schedule, a warm floor by
  time window so a monitoring pool is never cold when its checks fall due.
  Set it with `PATCH /api/v1/orgs/{org}/locations/{id}`:

  ```json
  {
    "minimumSchedule": {
      "timezone": "Europe/Berlin",
      "windows": [
        { "days": [1, 2, 3, 4, 5], "start": "07:00", "end": "20:00", "workers": 4 },
        { "days": [1, 2, 3, 4, 5, 6, 7], "start": "00:00", "end": "24:00", "workers": 1 }
      ]
    }
  }
  ```

  Days are ISO weekdays (1 is Monday), times `HH:MM` in the schedule's time
  zone, a window ending at a later time on the same day (`24:00` at the
  latest; split one across midnight in two). Overlapping windows take the
  largest.

A private pool's signal needs a key of its organization with
`checks:read`. A public pool's is for the platform's staff, who can also
scrape it: `/metrics` carries every pool as
`ferricheck_pool_desired_workers{pool,pool_slug}`,
`ferricheck_pool_desired_minimum`, `ferricheck_pool_workers`,
`ferricheck_pool_oldest_queued_seconds`,
`ferricheck_pool_slots{resource,state}`,
`ferricheck_pool_jobs{kind,resource,browser,labels,isolation,state}` and
`ferricheck_pool_unsatisfiable_jobs{kind,resource,browser,labels,isolation}`,
read from the database at each scrape (any replica answers alike). Each
pool exports its 16 busiest requirement sets; the rest are summed into one
series with `kind="other"`.

With KEDA, scale the runner Deployment on the API through the metrics-api
scaler, targeting one worker per unit of `desiredWorkers`:

```yaml
apiVersion: keda.sh/v1alpha1
kind: ScaledObject
metadata:
  name: ferricheck-runners
spec:
  scaleTargetRef:
    name: ferricheck-runner
  minReplicaCount: 0
  maxReplicaCount: 50
  triggers:
    - type: metrics-api
      metadata:
        url: "https://ferricheck.example.com/api/v1/orgs/acme/locations/eu-pool/signals"
        valueLocation: "desiredWorkers"
        targetValue: "1"
        authMode: "bearer"
      authenticationRef:
        name: ferricheck-api-key
---
apiVersion: keda.sh/v1alpha1
kind: TriggerAuthentication
metadata:
  name: ferricheck-api-key
spec:
  secretTargetRef:
    - parameter: token
      name: ferricheck
      key: api-key
```

Or with the Prometheus scaler, the query
`max(ferricheck_pool_desired_workers{pool_slug="eu-pool"})` and a threshold
of 1. A generic autoscaler (a cloud autoscaling group, Nomad) polls the
same endpoint every 15 to 30 seconds and sets its desired capacity to
`desiredWorkers`; keep its own minimum at zero and let `desiredMinimum`
hold the floor, so the schedule lives in one place. Scale down slowly
(several minutes of a lower number): a runner stopping lets its leases
lapse, and its work is handed out again.

Upgrade the control plane before its runners. A runner from before
capabilities keeps working against a newer control plane for at least one
release: it is handed jobs as before and treated as able to run anything,
so it is never offered labelled work. A newer runner against an older
control plane logs that the control plane must be upgraded and takes no
work.

## Sandboxes and public pools

Suites, browser sessions and every job with a browser (browser checks,
performance and accessibility audits, the AI author's look at a page) run
code an organization chose. On a public pool, which serves every
organization, that work goes only to runners that sandbox it: each job in a
fresh container of the job image, with no network but the job's own egress
proxy, removed when the job ends. A public pool takes no other runner: one
without a sandbox is refused (`403`, saying to set `FERRICHECK_SANDBOX`) when
it registers and on every claim and heartbeat, and stops rather than
retrying. Staff join the platform's runners to a public pool with its keys,
which only they can make. A private pool runs everything as processes unless its
admins turn on "Run customer code only in sandboxes" under Settings,
Locations (or `PATCH /api/v1/orgs/{org}/locations/{id}` with
`{ "isolation": "sandbox" }`); public pools always require it.

A sandboxed runner:

```bash
FERRICHECK_URL=https://ferricheck.example.com \
FERRICHECK_LOCATION_KEY=fcl_... \
FERRICHECK_SANDBOX=docker \
FERRICHECK_SANDBOX_IMAGE=ghcr.io/salamaashoush/ferricheck-job@sha256:... \
FERRICHECK_RUNNER_WORK_DIR=/var/lib/ferricheck \
FERRICHECK_RUNNER_LISTEN=0.0.0.0:9465 \
ferricheck-runner run
```

| Variable                                                                                                                                                                                           | Purpose                                                                                                                                                                                                                      |
| -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `FERRICHECK_SANDBOX`                                                                                                                                                                               | `docker` or `podman`: the runtime whose command line makes the containers; `kubernetes` for a pod per job through `kubectl` (Sandboxed runners on Kubernetes)                                                                |
| `FERRICHECK_SANDBOX_CLI`                                                                                                                                                                           | The runtime's command, when it is not on `PATH`                                                                                                                                                                              |
| `FERRICHECK_SANDBOX_IMAGE`                                                                                                                                                                         | The job image, pinned by digest; the runner warns about a tag                                                                                                                                                                |
| `FERRICHECK_SANDBOX_CPUS`, `FERRICHECK_SANDBOX_MEMORY_MB`, `FERRICHECK_SANDBOX_PIDS`                                                                                                               | Per job (default 2 CPUs, 2048 MiB with no swap beyond it, 1024 processes); a suite unit with several workers gets that many times each                                                                                       |
| `FERRICHECK_SANDBOX_DISK_MB`                                                                                                                                                                       | The scratch tmpfs, and what the job's directory may hold before its container is killed (default 2048)                                                                                                                       |
| `FERRICHECK_SANDBOX_GRACE`                                                                                                                                                                         | Seconds past the job's own limit (the check's timeout, the unit's, the session's) before its container is killed (default 60)                                                                                                |
| `FERRICHECK_SANDBOX_SECCOMP`                                                                                                                                                                       | A seccomp profile in place of the runtime's default                                                                                                                                                                          |
| `FERRICHECK_SANDBOX_USER`                                                                                                                                                                          | The `uid:gid` jobs run as; the runner's own by default, never root                                                                                                                                                           |
| `FERRICHECK_SANDBOX_RUNTIME_CLASS`, `FERRICHECK_SANDBOX_NODE`, `FERRICHECK_SANDBOX_NAMESPACE`, `FERRICHECK_SANDBOX_OWNER_POD`, `FERRICHECK_SANDBOX_OWNER_UID`, `FERRICHECK_SANDBOX_NETWORK_POLICY` | Kubernetes only, all set by the Helm chart: the gVisor or Kata class job pods run in (required), the runner's node, namespace and pod, and the network policy that must shut job pods in (default `ferricheck-sandbox-jobs`) |

- **Run sandboxed runners on hosts of their own.** Using the Docker socket
  is root on the host, so a sandboxed runner belongs on a machine that runs
  nothing else, never beside the control plane. Rootless Podman narrows
  that.
- **The work directory is shared at its own path.** The runtime mounts each
  job's directory into its container at the same path, so a runner that is
  itself a container mounts the host directory at the same path
  (`-v /var/lib/ferricheck:/var/lib/ferricheck`), and on a Mac with Colima
  or Docker Desktop it lives under the home directory. Avoid a path through
  a directory named `target`: ferridriver never takes test files from one.
  Jobs run as the runner's user, so the directory must be writable by it.
- **What a job's container gets:** no network interface but loopback, where
  the runner's bridge leads to the job's egress proxy (its tunnel, or out
  under the private-address policy, so the sandbox reaches neither private
  addresses nor the host); a read-only root, every capability dropped, no
  new privileges and the runtime's seccomp profile; the limits above; its
  own directory and nothing else of the runner's; no token or credential of
  any kind, its files and events leaving through the runner. HTTP-family
  checks run in the runner itself, under `FERRICHECK_ALLOW_PRIVATE_TARGETS`.
- **Leftovers.** Containers are named `ferricheck-job-<job>` and labelled
  `ferricheck.job` and `ferricheck.sandbox`. A runner that crashes takes its
  containers with it (each ends when the runner's end of its pipe closes),
  and one starting again removes any its last run left.
- Starting a container adds about 80 ms to a job (Docker on Colima, eight
  cores), and removing it about 25 ms.

`serve --embedded-runner` takes the same settings. Without them its pool
`local` runs every organization's browser jobs in the control plane's own
process and says so at startup: a single-binary install for organizations
its operator trusts, and nothing more. It refuses to start while another
control plane replica uses the database, and a replica started beside it
raises the platform's "replicas disagree" alert (critical). The database
holds every other public pool to `sandbox`.

### The job image

`Dockerfile.sandbox` builds it: ferridriver at the commit the control plane
pins, Chromium and axe-core (`--build-arg BROWSERS="chromium firefox webkit
lightpanda axe"` for more), the static `wlandr` binary at `/usr/local/bin/wlandr`
for native Wayland live sessions, and `ferricheck-sandbox`. Nothing of the
control plane or the runner is in it.

```bash
docker build -f Dockerfile.sandbox -t registry.example.com/ferricheck-job:0.2.0 .
docker push registry.example.com/ferricheck-job:0.2.0
docker buildx imagetools inspect registry.example.com/ferricheck-job:0.2.0   # its digest
```

A ferridriver already built for the image's architecture replaces the
pinned release the build downloads:
`--build-context ferridriver=<dir holding ferridriver>`
(`just sandbox-image` passes its arguments on). To update, build and push a
new image, set `FERRICHECK_SANDBOX_IMAGE` to the new digest and restart the
runners one at a time: a runner pulls a missing image before it takes work,
and a job never pulls (`--pull never`), so every job of a runner runs the
image it started with. Going back is the old digest. Keep `FERRIDRIVER_VERSION`
in step with the `ferridriver-*` version in `Cargo.toml`, which the
runner's trace reading comes from.

## Proxies

The runner reads `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` and `NO_PROXY` (or
their lowercase forms) once, at start, for two kinds of traffic:

- Its own connection to the control plane.
- HTTP, multistep and SSL checks. A TLS target is reached through a
  `CONNECT` tunnel, so certificates and client certificates work end to end;
  a plain HTTP target is requested from the proxy in absolute form. Only
  `http://` proxy URLs are supported for checks; credentials in the URL
  (`http://user:password@proxy:3128`) are sent as `Proxy-Authorization`.
- Browser checks: the browser is launched with the proxy as Playwright's
  `proxy` option (bypassing `NO_PROXY`), and the script's own requests see
  the same variables. A browser does not use the runner's CA file or a
  check's client certificate; a site signed by a private CA needs the CA in
  the runner host's trust store, or the check's "Ignore HTTPS errors".

`NO_PROXY` takes host names (matching subdomains too), IP addresses and
CIDR ranges, comma separated, and `*` for everything. Both kinds of traffic
read the same variables, so a runner that reaches the control plane
through the proxy but internal services directly lists those services in
`NO_PROXY`:

```bash
HTTPS_PROXY=http://proxy.corp.example.com:3128 \
NO_PROXY=.corp.example.com,10.0.0.0/8 \
ferricheck-runner run
```

TCP and DNS checks connect directly. A check going through the proxy shows
the proxy's address as the remote address on the run page. A runner left
on the default, refusing private targets, resolves a target's name itself
before using the proxy and refuses it if any address is private, so such a
runner needs DNS that resolves public names. Browser checks do not use these
settings yet.

## Certificate authorities and client certificates

- A proxy that inspects TLS, or internal services signed by a company CA:
  give the runner the CA's certificates in PEM with
  `FERRICHECK_CA_FILE=/etc/ssl/corp-ca.pem` (`--ca-file`). They are trusted
  beside the public roots for the control plane connection and for every
  HTTP, multistep and SSL check.
- One location's services: set the location's TLS defaults (a trusted
  CA, a client certificate and its key) on its Settings tab. Checks at
  the location use them unless they set their own.
- One check: its Options (HTTP), its certificate fields (SSL) or the
  section under its steps (multistep). A multistep step may also carry its
  own `tls` through the API.

CA bundles and client certificates are public and can be pasted as PEM; the
private key must be a secret, referenced as `{{NAME}}` (add it under
Secrets with "Several lines" on, so its line breaks survive). Like every
secret, it is decrypted only into the job that references it. A runner
whose check cannot use its material (a secret not found, PEM that does not
parse) records an error the check is to blame for.

Through the API and `deploy`, the same options are a `tls` object:

```toml
[[check]]
key = "intranet"
name = "Intranet"
kind = "http"
config = { url = "https://intranet.corp.example.com/health", tls = { caBundle = "{{CORP_CA}}", clientCert = "{{CLIENT_CERT}}", clientKey = "{{CLIENT_KEY}}" } }
```

## Browser sessions' browsers

`FERRICHECK_SESSION_BROWSER_ARGS` (`--session-browser-args`) starts every
browser session's browser with extra Chromium switches, comma separated:

```bash
FERRICHECK_SESSION_BROWSER_ARGS=--site-per-process ferricheck-runner run
```

- `--site-per-process` runs each site in a process of its own, as desktop
  Chrome does; a session's headless Chromium otherwise keeps a frame from
  another site in the page's process. Set it to watch and record pages as
  people's Chrome runs them. The live view offers a dropdown in such a
  frame as it does any other.
- It is the only switch accepted; any other stops the runner at start.
  Switches such as `--no-sandbox`, `--remote-debugging-port` or
  `--proxy-server` would undo Chromium's sandbox, the session's DevTools
  token or the egress proxy, and Chromium has too many switches to refuse
  the harmful ones by name.
- The switches apply to sessions, the agent's browser included, and
  not to browser checks or suites: a check's result must not depend on
  which of a location's runners ran it, and its browser may be Firefox or
  WebKit.
- `serve --embedded-runner` takes the same setting.

## Live session display (`wlandr`)

Linux and Docker runners can host live browser sessions over native Wayland
(`wland`) instead of browser-protocol Screencast by running a per-session
headless Wayland compositor (`wlandr`).

- **Official Docker images (`Dockerfile` and `Dockerfile.sandbox`):** Both
  images bundle the static `wlandr` binary (`0.1.0-261125-0023837`) at
  `/usr/local/bin/wlandr`. No GPU, display server or extra container privileges
  are needed: `wlandr` binds only to loopback (`127.0.0.1`), runs with XWayland
  disabled, keeps its Wayland socket under `/tmp/wland` and works out of the
  box under `--read-only`, `--cap-drop ALL`, `--security-opt no-new-privileges`,
  a non-root UID and `--tmpfs /tmp`.
- **Bare-metal Linux runners:** On startup (and during capability probes), the
  runner runs `wlandr --version` and verifies that `features:` lists both
  `profile:session` and `http`. When present, the runner advertises the version
  in `capabilities.wlandr` (and in the `wlandr` label of
  `ferricheck_runner_info` on `/metrics`), and the location reports
  `wlandAvailable: true`. Place `wlandr` on `PATH` (for example
  `/usr/local/bin/wlandr`) or set its path explicitly with `--wlandr` /
  `FERRICHECK_WLANDR` (`serve --embedded-runner` accepts the same option):

  ```bash
  FERRICHECK_WLANDR=/usr/local/bin/wlandr ferricheck-runner run
  ```

  On sandboxed runners, `wlandr --version` is probed inside the configured
  sandbox job image rather than on the host.

- **Mixed runner pools:** A session created with `display: "wayland"` is routed
  only to online runners advertising `capabilities.wlandr` (and refused if none
  are available at the location). A session using `display: "auto"` (the
  default) works across mixed Linux, macOS and Windows pools: runners with
  `wlandr` serve Chromium, Firefox and WebKit over Wayland, while macOS/Windows
  runners, Linux runners without `wlandr`, and Lightpanda automatically fall
  back to Screencast.
- **Reverse proxies:** Wayland display traffic uses binary WebSocket frames up
  to 32 MiB on `/sockets/sessions/{org}/{project}/{id}/wland` through the web
  app (or `/api/v1/orgs/{org}/projects/{project}/sessions/{id}/wland` directly
  to `ferricheck-server` or a session gateway). If you terminate TLS behind
  Nginx, Caddy or a Kubernetes Ingress, pass WebSocket upgrades on those paths,
  disable proxy buffering (for example `proxy_buffering off`), allow WebSocket
  frames up to 32 MiB and keep idle connections open past the 20-second ping
  interval.

## When a location loses its runners

A private location whose runners have all been silent for its alert delay
(10 minutes by default, set on the location's Settings tab, or off) is
reported once, and again when a runner is back. So is one with checks whose
runners never connected, once that delay has passed since it was made. A
paused location is not reported: pause one (its Settings tab) for planned
network work, and its scheduled checks are skipped rather than failed. A runner older than the
control plane is reported once per version. The reports go to the channels
of the routes that cover locations, runners and tunnels (Alerts, Routes,
For "Locations, runners and tunnels"); with none, the fallback route takes
them, which emails the owners and admins until it is changed. PagerDuty and other
incident tools receive an offline report and its recovery under one
deduplication key, so the recovery resolves the page.

## Locations and runners from a terminal

The CLI drives the same API as the location pages, with an API key whose
role is admin, and prints a table, or `--output json` for scripts:

```bash
ferricheck locations list
ferricheck locations projects office --project payments --project storefront
ferricheck locations projects office --all
ferricheck locations keys list office
ferricheck locations keys create office --name k8s --label subnet:a
ferricheck locations keys revoke office k8s --disconnect
ferricheck runners list --location office
ferricheck runners pause office-1
ferricheck runners resume office-1
ferricheck runners drain office-1
ferricheck runners remove 0192a3b4-0000-7000-8000-000000000000
```

`locations list` shows each location's ID, status, runners online of
total, the versions they run and the projects it runs. `locations
projects` shows a location's projects, or with `--all` or `--project`
sets them. `keys create` prints the key once. A
runner is named by its id or its name; `--location` narrows a name that
two locations share.
