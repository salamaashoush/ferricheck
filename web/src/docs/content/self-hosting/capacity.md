---
summary: What one control plane and one runner carry, as measured, and how to load test an install.
---

Measured with `just load` (`crates/ferricheck-load`), which starts two
release replicas of `ferricheck-server serve` on one database behind a TCP
balancer, real `ferricheck-runner` processes and a real `ferricheck-tunnel`
agent, and drives them through the API and `ferricheck run` as customers do. Each
scenario signs up an organization of its own; the JSON report lands in
`data/load/report.json`. Give it a database of its own:

```bash
FERRICHECK_LOAD_DATABASE_URL=postgres://ferricheck:ferricheck@localhost:5455/ferricheck_load \
FERRICHECK_FERRIDRIVER=/path/to/ferridriver just load all
```

The numbers below come from one Apple M5 Max (18 cores, 48 GiB, macOS 27)
holding everything: both replicas, every runner and browser, the agent,
and Postgres 18 in a Lima VM (8 vCPU, 15.6 GiB), with ferridriver built
`release-fast`. The machine was running other work at the same time, so
treat them as a floor rather than a ceiling.

- **A 5,000-test suite** (25 tests a file, 20 ms each) on 8 runners with
  4 browser slots each. Listing took 0.6 s and `ferricheck run` shipped
  it (hash, upload, create) in 1.9 s; the control plane packed 167 units.
  The first result arrived 3.6 s after shipping and the last at 19.3 s:
  318 results a second on average, 366 at the peak, with no unit handed
  out twice. The run page's reads on the finished run: the run 11.5 ms
  p50 (21 ms p95), every test of it 42 ms (137 ms), the first page of
  1,000 results 14 ms (31 ms), all 5,000 results in 6 pages 83 ms, the run
  list 8.6 ms (15 ms). The replicas held 126 and 74 MiB.
- **40 agent sessions at once** (`cdp`) on 4 runners with 10 browser
  slots each, so the pool was exactly full. Admission took 1.9 s at p50
  and 7.9 s at p95, the last ones waiting for runners to report the
  slots the first ones freed, with no refusal; each browser was up 0.6 s
  (p95 2.7 s) after admission and all 40 within 13.5 s. CDP clients
  connected through the second replica, half of them relayed to the
  first: the handshake took 10.6 ms (31 ms p95) and a CDP round trip
  4.6 ms (12.8 ms). Ending all 40 took 0.5 s. A session costs the runner
  machine 170 to 365 MiB (one Chromium and its `browser serve`, measured
  from the machine's memory in use, not resident sizes, which count the
  browser's shared pages once per process); the replicas' own memory did
  not move. 200 sessions therefore need runner hosts with about 75 GiB
  between them, more than this machine had.
- **Monitors under a CI burst.** 200 HTTP monitors every 10 seconds (20
  runs a second) on 2 runners with 16 CPU and 4 browser slots each, then a
  2,000-test suite on the same pool for 59 seconds. Every scheduled run
  ran: 1,130 during the burst, starting 81 ms after it fell due at p50
  and 327 ms at p95, against 44 ms and 237 ms before it. The first
  measurement skipped one run in ten during the burst: the runner dropped
  its claim whenever a job ended while its browser slots were full, and
  the offers in the dropped answer outlived the monitors' interval. That
  is fixed in the runner.
- **A replica and a runner killed mid-run.** A 1,200-test suite (400 ms
  a test) on 4 runners, 4 sessions held and a tunnel carrying traffic,
  everything connected through the balancer. With the first replica
  killed at 30% of the results, every session was held by the second
  replica 227 ms later and answered CDP in 2.7 ms, and the tunnel opened
  connections again after 257 ms. With a runner killed at half way, its 4
  units went out again once their leases expired. The run passed in 111 s
  with exactly one final result for each of the 1,200 tests.
- **A tunnel for 30 minutes.** The job's proxy (the runner's egress code)
  on the second replica, the agent on the first, so every byte crossed
  the link between them; 4 connections downloading at once and a 64-byte
  echo every half second. It carried 1,855 GiB, 1,055 MiB/s on average
  and between 598 and 1,333 MiB/s in any one minute as the machine's other
  work came and went, with no connection dropped. The echo took 13.9 ms
  at p50, 26 ms at p95 and 31 ms at p99 behind the downloads. The
  replicas held 187 and 149 MiB in the first minute and 132 and 134 MiB in
  the last.

- **Busy browser sessions beside the API** (`traffic`). Four CDP
  sessions, each screencasting an animated page and taking screenshots
  back to back, 58 MiB/s between them, while a probe read an organization
  through the first replica, 20 ms apart. Carried by the replicas, they
  took them from 0.03 to 0.10 cores and from 314 to 344 MiB between them;
  with a session gateway (`--gateway <port>`) the replicas stayed at 0.03
  cores and 312 to 320 MiB, and the gateway took 0.05 cores and 40 MiB (17
  MiB idle). The probe went from 3.2 to 5.1 ms at p50 (4.7 to 7.5 ms at p99)
  either way: the browsers on the same machine, not the replicas, slowed
  it. A replica carries about 800 MiB/s of session traffic a core.

- **Scheduled runs at 10,000, 25,000 and 50,000 a minute**
  (`dispatch --per-minute N`). That many HTTP checks every minute, spread
  over it, from ten organizations on one public location, the first
  holding 60% of the checks; 16 stand-in runners with 32 slots each speak
  the runner protocol through the balancer and hold each job 150 ms, so
  what is measured is the control plane and its database. Postgres 18.7
  ran alone in a Lima VM (4 vCPU, 8 GiB, `shared_buffers` 2 GB, `fsync` and
  `synchronous_commit` on) reached at its own address; each replica held
  20 API, 10 background and 4 claim connections. Start lag runs from when a run
  fell due to when a runner acknowledged it, over the runs due in the
  middle three minutes. The replicas and runners ran on the Mac above
  while it ran other benchmarks.
  - At 10,000 a minute every run started, at 62 ms p99 for the large
    organization and 59 ms for the others; the database used 0.42 of its
    4 cores and a claim's statement took 0.6 ms on average.
  - At 25,000 a minute every run started, at 160 ms p99 (148 ms for the
    others), with 0.9 cores and claims of 2.1 ms.
  - At 50,000 a minute (833 a second) every run started, at 178 and 248 ms
    p99 for the large organization over two runs and 98 and 211 ms for the
    others, with 1.7 to 1.9 cores on average (2.3 at the peak) and claims
    of 5 to 6 ms. The release before held the same rate with 5.9 s p99 for
    the large organization, 11.4 ms claims and seven reports at a time
    waiting on one another's NOTIFY.
  - On a Postgres held to 900 MB with 128 MB of `shared_buffers`, 25,000 a
    minute ran twice with no backend killed for memory: each replica's
    four claim connections hold what claims work in, and the rest of the
    backends stay near 10 MB each.
  - With the runners gone for 90 seconds at 50,000 a minute, runs that
    could no longer start in time were recorded as not run 2,000 a
    transaction: never more than 6,700 waited past their deadline, against
    62,000 and climbing before, and once the runners were back they ran
    the queued work at 400 to 900 a second, against 150.

  With 100,000 jobs queued at one location, ranking them for a claim took
  1 ms for one or ten organizations and 4.5 ms for a hundred on that
  Postgres, idle. Postgres in Docker behind published ports was slower
  than the database it fronted: the port forwarding took two of the VM's
  cores, so give the database a network address of its own when measuring.

The scenarios take their sizes as flags (`--tests`, `--sessions`,
`--monitors`, `--tunnel-minutes`, ...); `ferricheck-load --help` lists
them.
