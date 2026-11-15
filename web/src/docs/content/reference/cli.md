---
summary: Every command of the ferricheck CLI, with its options and examples, read from the CLI itself.
---

`ferricheck` drives an organization from a terminal or a CI job: it deploys checks declared in a `ferricheck.toml`, runs them, runs test suites on a location's workers, and works incidents. The same binary runs a private location's runners (`ferricheck runner`) and tunnel agents (`ferricheck tunnel`); a self-hosted control plane is [ferricheck-server](/docs/server).

## Signing in

On your own machine, sign in once in the browser, ticking the organizations the login acts in. Commands act in the first unless `--org` names another, so they need no flags:

```shell
ferricheck login --url {% var "origin" /%}
ferricheck whoami
```

Over SSH or with no browser, `ferricheck login --device` prints a code to enter on any device. In CI, set `FERRICHECK_API_KEY`, or let the job's OIDC id token stand in for a key under one of the project's trust policies.

## Output for scripts and agents

With `--output json`, every command prints one document on standard output when it ends, `{ "ok": true, "data": ... }` or `{ "ok": false, "error": { "code": "...", "message": "..." } }`, and logs to standard error. The exit code is 0 on success, 1 on failure, and 2 when the command changed nothing and waits for a confirmation such as `--yes`. `ferricheck run` exits 3 when its suite run could not be judged.
