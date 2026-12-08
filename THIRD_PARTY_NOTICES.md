# Third-Party Notices

ferricheck incorporates or bundles third-party software and assets governed by their own licenses.

## Bundled Container Tools & Assets

| Component | Source | License | Usage |
| --- | --- | --- | --- |
| **ferridriver** | <https://github.com/salamaashoush/ferridriver> | MIT OR Apache-2.0 | Browser automation runtime, trace/perf libraries, and browser/axe-core installer bundled in `Dockerfile` and `Dockerfile.sandbox`. |
| **wlandr** | <https://github.com/pithings/wland> | MPL-2.0 AND MIT | Virtual display/Wayland session binary bundled in `Dockerfile` and `Dockerfile.sandbox` for interactive browser sessions. |
| **Geist & Geist Mono** | <https://github.com/vercel/geist-font> | OFL-1.1 | Variable UI and monospace fonts bundled in the web application via `@fontsource-variable/geist` and `@fontsource-variable/geist-mono`. |

Container images built from `Dockerfile` and `Dockerfile.sandbox` also install Ubuntu 24.04 system packages (including `tini`, `ffmpeg`, `fontconfig`, Liberation/DejaVu/Noto fonts, Docker CLI, and `kubectl`), browser binaries, and `axe-core` under their respective upstream licenses.

## Dependency License Auditing

- **Rust workspace**: All crate licenses, advisories, bans, and sources are continuously audited in CI with [`cargo-deny`](https://github.com/EmbarkStudios/cargo-deny) using [deny.toml](deny.toml). Run `cargo deny check` locally to verify compliance across all release targets.
- **Web application**: Package advisories are audited via `cd web && bun run audit` (or `just audit`).
- **Terraform provider**: Go module dependencies are pinned in [terraform-provider-ferricheck/go.mod](terraform-provider-ferricheck/go.mod) and verified via [terraform-provider-ferricheck/go.sum](terraform-provider-ferricheck/go.sum).
