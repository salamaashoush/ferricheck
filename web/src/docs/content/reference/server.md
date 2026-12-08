---
summary: Every command of ferricheck-server, the control plane an operator runs, with its options and examples, read from the binary itself.
---

`ferricheck-server` is what you run to host ferricheck yourself: the control plane with its API, scheduler and notifier, the session gateway, the migrations, the `healthcheck` probe, and the commands that need the control plane's database and keys. It ships in the slim `ghcr.io/salamaashoush/ferricheck-server` (~45 MB) image for multi-replica installs, in the all-in-one `ghcr.io/salamaashoush/ferricheck-selfhost` (~1.4 GB) image with `--embedded-runner`, and as a prebuilt binary via `install.sh --bin ferricheck-server`. Private-location runners and tunnel agents run the separate `ferricheck-runner` and `ferricheck-tunnel` binaries. [Self-hosting](/docs/self-hosting/overview) says how the pieces fit.

```shell
ferricheck-server migrate
ferricheck-server serve --embedded-runner
```

`ferricheck-server serve --embedded-runner` also runs a runner in its own process, registered as the public location `local`, so a small install needs no runner of its own. Options are read from the environment as well as flags: every option below names its variable.
