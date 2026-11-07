---
summary: Run a project's checks from a pipeline and fail the step when one fails.
---

`ferricheck trigger` runs a project's checks now. `--tag` picks the checks
carrying a tag (repeat it to require several), `--check` adds one by id,
`--all` takes every check of the project, and `--location` narrows the set.
The project comes from `--project`, then `FERRICHECK_PROJECT`, then the
`project` of `./ferricheck.toml`; with none of them the command fails and
names the projects the key reaches. Every project command finds its
project the same way, and `ferricheck projects list` shows them. With `--wait` it prints each run as it finishes
and exits non-zero if any failed, or if they are still running after
`--timeout` seconds (600 by default). These runs are not retried and show as
triggered by the API, not by hand.

A deploy job that syncs the checks and then smoke-tests the release, using
the image built from this repository's `Dockerfile`:

```yaml
smoke:
  needs: deploy
  runs-on: ubuntu-latest
  env:
    FERRICHECK_URL: https://ferricheck.example.com
    FERRICHECK_ORG: acme
    FERRICHECK_API_KEY: ${{ secrets.FERRICHECK_API_KEY }}
  steps:
    - uses: actions/checkout@v4
    - name: Sync checks
      run: >
        docker run --rm -v "$PWD:/work" -w /work
        -e FERRICHECK_URL -e FERRICHECK_ORG -e FERRICHECK_API_KEY
        registry.example.com/ferricheck:latest deploy --yes
    - name: Smoke test
      run: >
        docker run --rm
        -e FERRICHECK_URL -e FERRICHECK_ORG -e FERRICHECK_API_KEY
        registry.example.com/ferricheck:latest trigger --tag smoke --wait --timeout 300
        --idempotency-key smoke-${{ github.run_id }}
```

The declaration was reviewed in the pull request, so the deploy step passes
`--yes` to let it delete checks the file dropped. The smoke step's key makes
a rerun of the job return the same batch instead of starting another.

The key needs `runs:trigger`, and `checks:write` for the deploy. A failing
run prints its error and run id:

```text
batch 01a1609a-8f22-735b-a23b-281852ebd8d4: 2 runs queued
passed    Health (eu-west) 84 ms
failed    Checkout (eu-west) 2310 ms: Expected status code is less than 400, got 503 (run 01a1609a-8f30-74ca-889a-50e41c2a212e)
Error: 1 of 2 runs failed
```

The same batch is `POST /api/v1/orgs/{org}/projects/{project}/batches` with `tags`, `checks`
and `locations`, or `all` for every check of the project, and `GET /api/v1/orgs/{org}/projects/{project}/batches/{id}` reports
`pending`, `passed` or `failed` with every run's status and error. Add
`?waitSeconds=25` to hold the request until the batch settles (at most 25
seconds a request) instead of polling; `GET .../jobs/{id}` takes it too.
