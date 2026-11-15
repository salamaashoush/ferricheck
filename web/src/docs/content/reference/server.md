---
summary: Every command of ferricheck-server, the control plane an operator runs, with its options and examples, read from the binary itself.
---

`ferricheck-server` is what you run to host ferricheck yourself: the control plane with its API, scheduler and notifier, the session gateway, the migrations, and the commands that need the control plane's database and keys. It is in the image as `ferricheck-server`, beside the `ferricheck` CLI that runners and tunnel agents run, and it is attached to each release for Linux. [Self-hosting](/docs/self-hosting/overview) says how the pieces fit.

```shell
ferricheck-server migrate
ferricheck-server serve --embedded-runner
```

`ferricheck-server serve --embedded-runner` also runs a runner in its own process, registered as the public location `local`, so a small install needs no runner of its own. Options are read from the environment as well as flags: every option below names its variable.
