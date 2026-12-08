# `ferricheck-cli-common`

Shared command-line infrastructure used across the [`ferricheck`](../ferricheck/README.md), [`ferricheck-runner`](../ferricheck-runner/README.md), [`ferricheck-tunnel`](../ferricheck-tunnel/README.md), and [`ferricheck-server`](../ferricheck-server/README.md) binaries.

## What It Provides

- **Global CLI Flags (`Global`)** — flattened into every command across all binaries:
  - `--output human|json` (`FERRICHECK_OUTPUT`): switches between human-readable tables/lines and a single machine-readable `{ ok, data, error }` JSON document on `stdout` (routing logs to `stderr`).
  - `--log-json` (`FERRICHECK_LOG_JSON`): emits structured JSON log lines for log shippers.
- **Output Envelope (`output.rs`)** — safe `stdout` writer (handles broken pipes cleanly without panicking) and structured exit-code/error formatting.
- **Telemetry & OTLP Tracing (`telemetry.rs`)** — initializes `tracing-subscriber` and, when built with the optional `otel` Cargo feature, exports OpenTelemetry spans over OTLP HTTP/protobuf using standard `OTEL_EXPORTER_OTLP_*` environment variables.
- **CLI Reference Generator (`reference.rs`)** — serializes clap command trees into JSON for the in-app Markdoc documentation (`just generate`).

## Cargo Features

- `otel` — enables `opentelemetry`, `opentelemetry_sdk`, `opentelemetry-otlp`, and `tracing-opentelemetry`.

## Test

```bash
cargo test -p ferricheck-cli-common --all-features
```
