# `ferricheck-exec`

Check execution engine and secret redactor shared by the developer CLI (`ferricheck test --local`) and the operator runner daemon (`ferricheck-runner`).

## What It Provides

- **Check Executors (`exec/`)** — native Rust clients for `http`, `multistep`, `tcp`, `dns`, `ssl`, `mcp`, and `llm`, plus `ferridriver`-backed executors for `browser`, `performance`, `accessibility`, `audit`, `heap`, and `webmcp`.
- **Secret Redaction (`secrets`)** — template substitution (`{{NAME}}`) and secret redaction across logs, assertions, traces, and captured traffic.
- **Egress Proxy Settings (`egress::Settings`)** — per-job proxy credentials and browser context proxy descriptors.
- **Runner Runtime Hooks (`hooks`, `worker`, `visual`)** — lightweight traits (`SandboxExec`, `ProcessTracker`, `FileOpener`, `WarmWorkerPool`) that let `ferricheck-runner` plug in container sandboxes, Unix process-group tracking, kernel-hardened file opening, and warm worker pools without pulling those daemon dependencies into the developer CLI.

## Test

```bash
cargo test -p ferricheck-exec --lib
```
