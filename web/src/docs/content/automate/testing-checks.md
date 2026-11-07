---
summary: Run what a declaration describes once, without saving it, locally or in CI.
---

`ferricheck test` runs the checks in the file `deploy` takes once, as tests
of unsaved definitions: nothing is saved, scheduled or deployed, and no
incident can open. It takes the same `--file`, URL, key and organization as
`deploy`, and exits non-zero when any test fails.

- `--tag` (repeatable, all required), `--check KEY` (repeatable) and globs
  matched against each check's `scriptFile` or key (`'checks/*.test.ts'`,
  `'api-*'`) choose the checks; with none, every check runs.
- Each check runs from its own `locations`; `--location SLUG` (repeatable)
  runs every selected check from those instead.
- `--environment NAME` runs the checks as they would run in that
  environment of the project, with its secrets and variables. The file's
  own variables (the project's, the environment's and each check's) count
  over the control plane's, as they will once deployed, so a test covers a
  change to them before it ships.
- `--env KEY=VALUE` supplies a value for `{{KEY}}` and `process.env.KEY` in
  this run only, over any secret or variable of that name, so a check can
  point at a staging host or use a CI-only token. `--env KEY` takes the value from the
  environment variable `KEY`, which keeps it out of the process list. The
  values are stored encrypted on the job, dropped when it ends, and redacted
  from its report like secrets.
- `--reporter human` (default) prints a line per test as it finishes, `json`
  prints one document at the end, and `junit` prints JUnit XML for a CI
  test report. `--timeout` (600 seconds by default) bounds the wait.

```shell
$ ferricheck test --env HEALTH_PATH=readyz
passed    api-health (local) 0 ms
failed    api-created (local) 1 ms: Expected status code equals 201, got 200 (job 01a162bf-f6ed-79d7-9f62-a3329bfada55)
passed    api-port (local) 0 ms
passed    home (local) 415 ms
failed    checkout (local) 2403 ms: Step 1, checkout confirms the order: getByRole('heading', { name: 'Order confirmed' }) was not visible after 2.00 s. (line 5) (job 01a162bf-f6fc-7257-8f4d-e48288e55bfa)
Error: 2 of 5 tests failed
```

A failed test names its job; `GET /api/v1/orgs/{org}/projects/{project}/jobs/{id}` returns its
full report. Each test is `POST /api/v1/orgs/{org}/projects/{project}/checks/test`, which an
agent reaches as the MCP tool `test_check`. A pull request job that runs
`ferricheck test --reporter junit > ferricheck.xml` before the deploy job
keeps a failing check from going live.
