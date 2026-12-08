---
summary: Run a ferridriver suite on a location's workers from CI, with re-attempts that rerun only what failed.
---

`ferricheck run` runs a ferridriver suite, JS/TS specs or Cucumber
features, on a location's runners instead of the CI machine, and exits
with its verdict. It is not `ferricheck test`, which tries the checks a
declaration file describes; `run` takes the suite as it is, with its own
`ferridriver.toml`, and needs no declaration.

In the suite's directory (or with `-C <dir>`):

1. It lists the suite with the local `ferridriver` (`FERRICHECK_FERRIDRIVER`
   or the one on `PATH`), with only the suite's own config, as the runners
   will run it. A listing with errors, such as an undefined or ambiguous
   step, fails the step and ships nothing. Without `--bdd` or `--specs` it
   runs specs, or features when there are no specs. Arguments after `--`
   select tests as they would for `ferridriver test --list`: files (globs
   under the config's `testDir`), `--grep`, `--tag`, `--project`, or
   `--tags` for features.
2. It ships the files the suite needs, uploading only those the
   organization does not have yet: everything under the directory git
   would track (outside a repository, everything but dot-directories,
   `node_modules`, `.env` files and test output), every file the sources
   import by a relative path anywhere in the repository, each package they
   import from `node_modules` with the packages it depends on, and the
   `tsconfig.json` chain. Paths are kept relative to the repository's root,
   so shared files and hoisted `node_modules` come along; install
   dependencies before `ferricheck run`. Packages ferridriver serves itself
   are never shipped. Config layers outside the suite's directory (the
   repository root's, the user's, the machine's) do not apply on the
   runners, so keep settings in the suite's own config.
3. It starts the run, prints each result as it is recorded, and exits 0
   when it passed (a test that passed on a retry counts, marked flaky), 1
   when a test failed or the suite could not run, and 3 when the run has no
   verdict: the platform could not run some tests after three tries, it was
   cancelled, or `--timeout` passed while it was still running. Ctrl-C
   cancels the run.

```text
listed 214 tests with ferridriver test
shipped 3120 files (4 new, 18 KiB)
suite run 01a1645f-6cc9-7163-a2aa-f987e12bb7ff: 214 tests in 12 units on eu-pool
  https://ferricheck.example.com/acme/web/suites/e2e/runs/01a1645f-6cc9-7163-a2aa-f987e12bb7ff
  passed   tests/cart.spec.ts › adds to cart  812 ms
  retry    tests/checkout.spec.ts › pays  30012 ms: Test timeout of 30000ms exceeded
  flaky    tests/checkout.spec.ts › pays  2210 ms
  ...
passed: 214 tests: 211 passed, 1 flaky, 0 failed, 2 skipped
```

Options:

- `--project` (or `FERRICHECK_PROJECT`) is the ferricheck project the run
  and its tests' history belong to; `--environment` picks one of its
  environments.
- `--location` picks the location whose runners run it;
  without it, a location with a runner online that runs suites, the
  organization's own first. `--label` (repeatable) and `--browser` narrow
  which runners there take its tests.
- `--env NAME` (repeatable) hands the suite a secret or variable, read in
  the suite as `process.env.NAME`, resolved from the environment, then the
  project, then the organization. Names the runner keeps for itself
  (`PATH`, `NODE_*`, `FERRIDRIVER_*`, and the like) are refused. Secrets are
  redacted from every event and trace the runners send back.
- `--retries` overrides the suite's retries, `--workers` runs that many
  ferridriver workers (each with a browser) per unit, `--max-failures`
  stops handing out tests once that many have failed and stops the units
  already running, and `--unit-seconds` sets how long a unit of tests should
  take (30 by default).
- `--reporter junit=results.xml` (repeatable; `json=...`, `blob=...`, or any
  reporter `ferridriver merge-reports` knows) writes a report from the
  merged results once the run ends, every attempt of a test folded into
  one, for the CI's test tab. A `blob` report opens with
  `ferridriver show-report`.
- On GitHub Actions, GitLab CI and Buildkite the run records the
  repository, branch, commit (a pull request's head commit, not the merge
  commit), its subject, the pull request, what triggered the build, the
  build link, and the build's id and attempt. The same build, attempt and
  work return the same run, so a retried step follows the run it started;
  legs of a matrix that differ in browser, labels or files get runs of
  their own. Outside CI the checkout's repository, branch, commit and
  subject are recorded, and `--idempotency-key` covers a retried
  invocation.
- A re-attempt of a build (`GITHUB_RUN_ATTEMPT` above 1, a Buildkite
  retry) runs only the tests the attempt before left without a final
  pass, a serial group whole; when nothing failed there, it reports that
  attempt's run. `--rerun-all` runs everything. A retried GitLab job is a
  new job, so it runs everything.
- SIGTERM, which a CI system sends a job it cancels, cancels the run as
  Ctrl-C does, recorded as cancelled by CI.
- `--fail-on-flaky` exits 1 when a test was flaky; otherwise a flaky test
  passed. A test muted on the suite's page still runs, and its failure is
  printed as muted and fails nothing.
- `--github-status` posts a commit status `ferricheck/<suite>` (pending,
  then the verdict), `--github-check` creates a **GitHub Check Run** with
  structured failure annotations on the commit (`permissions: checks: write`),
  and `--pr-comment` keeps one comment per suite on the pull request with the
  failed and flaky tests, each failure marked new or failing on the default
  branch too (`permissions: statuses: write, pull-requests: write`). All three
  use the job's `GITHUB_TOKEN`; the server holds no repository credential.
  What GitHub refuses, a spent rate limit included, is printed and never fails
  the run.
- On **GitLab CI**, `--gitlab-status` posts a commit status and `--mr-comment`
  maintains a single merge-request note with failed and flaky tests, using
  `GITLAB_TOKEN` (or `CI_JOB_TOKEN`).
- `--source` names the suite and scopes test identities within the
  project. It defaults to the repository and the suite's directory
  (`acme/web:e2e`), so a test keeps its history across runs, branches and
  machines. The first run of a source makes its suite, which takes the
  repository's default branch from CI.
- `--tunnel office` sends the tests' connections through one of the
  project's tunnels; `--tunnel` alone opens one from this machine for the
  run (see Tunnels).

A GitHub Actions job running a spec suite at a private location, posting
its verdict to the pull request and publishing the JUnit report (the
project's Suites page shows the same file under Set up CI):

```yaml
e2e:
  runs-on: ubuntu-latest
  permissions:
    contents: read
    statuses: write
    pull-requests: write
  env:
    FERRICHECK_URL: https://ferricheck.example.com
    FERRICHECK_ORG: acme
    FERRICHECK_API_KEY: ${{ secrets.FERRICHECK_CI_KEY }}
    FERRICHECK_PROJECT: web
    GITHUB_TOKEN: ${{ github.token }}
  steps:
    - uses: actions/checkout@v4
    - run: npm ci
      working-directory: e2e
    - name: Run the suite on the grid
      working-directory: e2e
      run: >
        ferricheck run --location eu-pool --env BASE_URL --env TEST_PASSWORD
        --max-failures 20 --reporter junit=results.xml --github-status --pr-comment
    - uses: actions/upload-artifact@v4
      if: always()
      with:
        name: e2e-results
        path: e2e/results.xml
```

`ferricheck` and `ferridriver` must be on the job's `PATH` (or set
`FERRICHECK_FERRIDRIVER`). A Cucumber suite is the same with `--bdd`, or
nothing when its directory holds only features. On GitLab CI the same
variables and command run in a job's `script`; there and on Buildkite the
build identity is read from the job's own variables.

The key needs `suites:run`, which also reads results. Runners take suite
units when they have `ferridriver` and the browser the run needs; each unit
holds one browser slot, and one more for each further worker it was given.
A unit whose runner stops calling in is handed out again with only the
tests it left unfinished; `GET /api/v1/orgs/{org}/projects/{project}/suite-runs/{id}` shows
each unit, its delivery and its runner. The web app's Suites page lists
runs by project, branch and status, a run's page follows it live with every
test's attempts, errors, traces and screenshots, and a test's page shows its
history, duration and flake rate.

Over HTTP, under the project: `POST /blobs/missing`, `POST /blobs` (the
pack) and `PUT /manifests/{digest}` ship the files, each project seeing
only the files it shipped itself, `POST /suite-runs` starts a run
(`rerunOf` and `onlyFailed` run an earlier run's tests again), and
`GET /suite-runs/{id}?waitSeconds=25`, `.../results?after=<seq>`,
`.../tests?outcome=failed,flaky` and `POST .../cancel` follow it. Suite runs
are kept as long as the organization's runs.

## Migrating an existing Playwright suite

Run `ferricheck migrate playwright` inside any repository with a
`playwright.config.{ts,js,mjs,cjs}` to scan your specs, flag Playwright-only
patterns, generate a drop-in `ferridriver.toml` (with `@playwright/test`
module aliasing), and print a ready-to-commit GitHub Actions or GitLab CI
workflow:

```bash
ferricheck migrate playwright --dir ./e2e --write --ci github
```

Pass `--ci gitlab` for a GitLab CI template, or `--overwrite` to replace an
existing `ferridriver.toml`.

## Report exports (CTRF, SARIF, HTML, JUnit)

Download any completed suite run in six standard formats from the run's
**Export** menu or via
`GET /api/v1/orgs/{org}/projects/{project}/suite-runs/{id}/export?format=<fmt>`:

- `ctrf`: **Common Test Report Format (CTRF)** JSON for universal CI dashboards and flaky-test tools.
- `sarif`: **SARIF v2.1.0** JSON for GitHub Code Scanning and security/quality gates.
- `html`: self-contained standalone HTML report for archiving or sharing offline.
- `junit`, `json`, and `markdown`: XML test reports, raw JSON, and PR-friendly Markdown summaries.

## Suite failure clusters

Each suite aggregates recurring failures across recent runs into
**Failure Clusters** on the suite's page (and at
`GET /api/v1/orgs/{org}/projects/{project}/suites/{id}/clusters`), grouping
tests that fail with the same normalized error signature so a single broken
dependency or selector change surfaces as one cluster instead of dozens of
unrelated red rows.

## Built-in BDD step catalog

Cucumber `.feature` suites running on `ferridriver-bdd` ship with a
**17-module built-in step catalog** (with syntax highlighting and live
autocompletion in the web editor) covering `navigation`, `interaction`,
`assertion`, `wait`, `api`, `cookie`, `dialog`, `emulation`, `file`, `frame`,
`javascript`, `mouse`, `network`, `screenshot`, `storage`, `variable`, and
`window` steps — so common browser journeys need little or no custom step
glue.
