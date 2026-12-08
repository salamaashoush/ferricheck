---
summary: Install the CLI, declare a check in a ferricheck.toml beside your code, run it once and deploy it.
---

Monitoring as code keeps a project's checks in a repository, reviewed like the code they watch. The CLI reads a `ferricheck.toml`, runs what it declares, and makes the project match it.

## Install the CLI

This server installs the CLI that matches its own version, for macOS and Linux on arm64 and amd64:

```shell
curl -fsSL {% var "origin" /%}/install.sh | sh
```

Before you have a server running (or to install operator binaries such as `ferricheck-runner`, `ferricheck-tunnel`, or `ferricheck-server` via `--bin`), you can also use the standalone installer from GitHub Releases:

```shell
curl -fsSL https://raw.githubusercontent.com/salamaashoush/ferricheck/main/install.sh | sh
```

Both scripts verify the SHA-256 checksum published beside the archive and install `ferricheck` into `~/.local/bin` (override with `--dir` or `FERRICHECK_INSTALL_DIR`). Add shell completions with the `completions` subcommand (`zsh`, `bash`, `fish`, `powershell`, `elvish`) and keep the CLI up to date with the `upgrade` subcommand.

## Sign in

```shell
ferricheck login --url {% var "origin" /%}
```

Your browser opens on ferricheck, where you pick the organization and what the CLI may do. Over SSH, or with no browser, add `--device` and enter the code it prints on any device. `ferricheck whoami` says who the CLI acts as.

## Write the first check

In your repository:

```shell
ferricheck init --project {% var "project" /%} --url https://example.com
```

`ferricheck init` writes a `ferricheck.toml` naming the project, with one HTTP check that requests the address every five minutes. It never replaces a file that exists. Every key the file takes is in the [ferricheck.toml reference](/docs/reference/ferricheck-toml).

## Run it once

```shell
ferricheck test
```

`ferricheck test` runs every check the file declares once, at a location, without saving anything, and exits non-zero when one fails.

## Deploy it

```shell
ferricheck deploy --dry-run
ferricheck deploy
```

The dry run prints what would change. The deploy creates the check, and its first run starts at once; the project's overview shows it arrive. A later deploy updates the check by its `key` and removes keyed checks the file no longer declares, unless you pass `--no-prune`.

## From CI

In a CI job, the CLI reads `FERRICHECK_URL`, `FERRICHECK_ORG` and `FERRICHECK_API_KEY`, or, on GitHub Actions, GitLab CI or Buildkite, exchanges the job's OIDC id token under one of the project's trust policies so no key sits in CI. A project's {% app path="/[org]/[project]/suites/setup" %}Set up CI{% /app %} page writes the job for each provider.
