# `ferricheck-load`

Multi-replica load, soak, and failover test harness. Spins up two release `ferricheck-server` replicas (and an optional dedicated session `gateway`) over a dedicated Postgres 18 database, real `ferricheck runner` processes, and a real `ferricheck tunnel` agent, drives them over the public API and CLI, and writes a structured JSON benchmark report.

Measured numbers and capacity planning guidance are documented in [`web/src/docs/content/self-hosting/capacity.md`](../../web/src/docs/content/self-hosting/capacity.md).

## Scenarios

| Scenario | What It Measures |
|---|---|
| `suite` | Large `ferridriver` suite (default 5,000 tests across 8 runners × 4 browsers): listing, blob packing, result ingestion, and run-page queries. |
| `sessions` | Concurrent browser/agent sessions (default 200 across 4 runners): admission control, cross-replica CDP relay, and memory usage. |
| `tunnel` | Long-running multiplexed tunnel soak (default 30 min, 4 concurrent streams) routed across replicas. |
| `failover` | Killing a control-plane replica and a runner mid-run and measuring recovery with zero lost work. |
| `monitors` | Scheduled monitors (default 200 every 10s) holding their schedule while a 2,000-test CI burst saturates the pool. |
| `traffic` | Busy live browser sessions measured against unrelated API route latency, CPU, and memory (with optional `--gateway <port>`). |
| `dispatch` | Multi-tenant scheduled HTTP dispatch (default 10,000 runs/min across 10 orgs with 60% big-tenant skew): start lag, fairness, claim latency, and Postgres CPU. |
| `all` | Runs `suite`, `sessions`, `monitors`, `failover`, and `tunnel` in sequence. |

## Usage

Always point `FERRICHECK_LOAD_DATABASE_URL` at a **dedicated** Postgres database (it intentionally ignores `DATABASE_URL` to protect your development database):

```bash
# Run one or more scenarios via just (builds release binaries automatically)
FERRICHECK_LOAD_DATABASE_URL=postgres://ferricheck:ferricheck@localhost:5433/ferricheck_load \
  just load monitors failover

# Run the full suite or tune scenario flags
FERRICHECK_LOAD_DATABASE_URL=postgres://ferricheck:ferricheck@localhost:5433/ferricheck_load \
  just load dispatch --per-minute 10000 --tenants 20
```
