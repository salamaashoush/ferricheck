# Suites

How ferricheck models a test suite run from CI, what each screen shows, and
how the server keeps one account of it. `DESIGN.md` holds the components
and the status vocabulary; `ARCHITECTURE.md` (Suite runs) holds shipping,
units, delivery and merged reports. This document is the product design
those serve.

## Where it started

The engine was ahead of the product. Content-addressed shipping,
pull-based units packed by measured duration, redelivery that never
spends a test's own retries, and merged reports through ferridriver's
reporters already worked. But there was no suite, only a stream of runs
named after their branch: every run on `main` read "main", and two
repositories in one project looked the same. Flakiness lived only inside
one run, quarantine was promised and never built, nothing compared a run
with the last good one, nobody was told about a failure except by the CI
job's exit code, rerunning what failed was API-only, GitHub matrix legs
silently shared one run (or got a `409`), and the app never showed how to
set CI up.

## The model

- **Suite.** One ferridriver project in one repository directory, named
  by its `source` (`acme/web:e2e`). It appears by itself the first time a
  run of it arrives in a project and is never created by hand. It has a
  name (its source until renamed), a **default branch** (taken from CI the
  first time it reports one, editable) and settings: the channels told
  when it fails or recovers. Its page answers "is this suite healthy on
  its default branch, and which tests are flaky".
- **Run.** One `ferricheck run`: a commit, its subject, a branch, a pull
  request, what triggered it, a CI build and attempt, a verdict. Every run
  belongs to one suite (`suite_runs.suite_id`, `NOT NULL`, written when
  the run is created).
- **Test.** A test of the suite under its stable identity, with a history
  across runs: pass, fail and flake rates, transitions, duration, and
  whether it is **muted**.
- **Attempt.** One try of a test in a run; ferridriver's retries and the
  platform's redeliveries are attempts.
- **Unit.** A batch of tests one worker leased: how the run was spread,
  shown on the run's Units tab, never something anyone manages.

Words: the sidebar says Suites; a run is a run, named by its commit
subject, else its short SHA; the place it ran is a **location**, never a
pool.

## Competitors: what we take, what we do not

From `competitors.md` (Checkly, Playwright, Currents, BrowserStack,
Cypress Cloud, Buildkite Test Engine, GitHub Actions).

Taken, with why:

- **Failed last time goes first** (Cypress spec prioritization): with
  `maxFailures`, a change that is still broken fails in the first minute.
  The run says which run it took the order from.
- **A CI re-attempt reruns only what had no final pass** (Cypress rerun,
  Currents `--last-failed`): a re-attempt exists because something failed.
  Anchored on build id and attempt, which runs already carry, so nothing
  is stateful.
- **CI cancelling the job cancels the run** (Checkly): otherwise workers
  keep running a suite nobody waits for.
- **Commit status and a PR comment from the run** (Currents, Cypress,
  Checkly), listing failed and flaky tests.
- **Flakiness as history on the default branch** (Buildkite transitions,
  Currents Test Explorer, BrowserStack), with "new failure" against
  "failing on main too" (Cypress Branch Review).
- **Mute, not skip** (Buildkite quarantine): a muted test runs and reports
  and cannot fail the run, the way a muted check's alerts are held.
- **Planned against actual per unit** (Buildkite timeline): how anyone
  judges the 30-second packing.
- **Status that says why**: Failing while running with a failure, who or
  what stopped a run.
- **Trust on immutable claims** (GitHub's `repository_id`): the GitHub
  trust policy template suggests ID claims.

Not taken, with why:

- **Static sharding** (`--shard`, bktec): pull-based leasing already
  absorbs slow and late workers.
- **Flaky counted as failed by default** (Buildkite): a flaky test passed.
  `--fail-on-flaky` opts in, as Playwright's flag does.
- **Stateful rerun flags and expiring build ids** (BrowserStack,
  Currents): reruns derive from build id and attempt.
- **Replacing the user's reporters** (Currents `pwc-p`): reports are
  merged through ferridriver's own.
- **A server-side JUnit writer**: the CLI writes reports with
  `ferridriver merge-reports`; the server keeps the events.
- **Holding a run open for late groups** (Cypress, 60 s): the listing is
  known up front, so a run settles the moment its last unit does.
- **A GitHub App**: the server would hold a repository credential. The
  CLI posts with the CI job's own token, works for self-hosted installs,
  and knows the SHA. An App can come later for runs started outside CI.

## Decisions

The owner took every recommendation of the research on 2026-10-30. Rebased
onto projects in the path, the one sidebar, and no compatibility:

1. **A suite object, derived.** `(project, source)` is unique; the first
   run of a source creates its suite in the same transaction. No backfill
   path in code: the migration gives existing runs their suites once.
2. **Matrix legs get their own runs.** A run's CI identity is `(project,
   build id, attempt, fingerprint)`. The fingerprint hashes what the run
   would do: manifest, listing, mode, workdir, config, source,
   environment, location, browser, labels, secrets' names, retries,
   workers, `maxFailures`, tunnel and whether its web servers run behind
   it. Each attempt of a build is a run of its own anyway, so a rerun of
   failures shares the first attempt's fingerprint, which is how it finds
   it. A
   retried step (same fingerprint) gets its run back; legs that differ in
   browser, labels or files get runs of their own. The `409` for "same
   build, other files" is gone. GitHub exposes no matrix index to a step,
   so the fingerprint, not the build id, tells legs apart.
3. **A CI re-attempt reruns only the failed tests by default.** On
   `GITHUB_RUN_ATTEMPT` above 1 (or a Buildkite retry) the CLI asks for
   `onlyFailed`; the server finds the previous attempt of the same build
   with the same fingerprint and runs the tests without a final pass
   across that attempt's chain, a serial group whole. `--rerun-all` runs
   everything. With no earlier attempt on record, everything runs; when
   the attempt before left nothing to rerun, its run is the answer.
4. **Commit status and PR comment from the CLI** (`--github-status`,
   `--pr-comment`) with `GITHUB_TOKEN`, so the server holds no repository
   credential. GitLab and Buildkite equivalents are later.
5. **Mutes are snapshotted when a run starts.** The tests muted then are
   muted for the whole run, so muting or unmuting later never rewrites a
   verdict. A mute needs a reason and lasts 14 days unless told otherwise;
   an expired mute ends by itself.
6. **Two flake numbers.** Flaky attempts (failed, then passed in one run)
   and transitions on the default branch (pass to fail and back between
   consecutive runs), side by side.
7. **The baseline** of a run is the latest settled run of its suite on the
   suite's default branch before it. Each test of a run says whether it
   passed, failed or was absent there.
8. **Notifications** go to the alert channels a suite names, when a run on
   its default branch fails after not failing, or passes after failing;
   optionally on every branch, each branch compared with itself. They
   ride the outbox as `suite.failed` and `suite.recovered`. A channel a
   suite names cannot be deleted (`409` naming how many suites).
9. **Visual review stays a page of its own.** The Review template needs
   the full width for the screenshot list beside the diff, which a run
   detail's 300px rail would take. It sits under the run's URL.
10. **No legacy links.** `/$org/$project/suites/$runId` is gone, not
    redirected; the CLI, the API's `url`, MCP text, notifications and the
    web all print the new URL. The CLI's `--pool` alias is gone.

## Status

One vocabulary through `status.tsx`:

- **Run**: Running (`info`), Failing (`bad`, running with a failure),
  Passed, Failed, Not judged (`neutral`, the platform could not run some
  tests), Cancelled (`neutral`, with "by Salama", "by CI" beside it). A
  run stopped by `maxFailures` is Failed with "after 10 failures".
- **Suite**: its latest run on the default branch, or No runs
  (`neutral`).
- **Test in a run**: Passed, Failed, Flaky (`warn`), Skipped, Muted
  (`neutral`, failed while muted), Pending (`info`).
- **Unit**: Queued, Running, Passed, Failed, Lost (`warn`, "its worker
  went away; its tests went out again"), Error, Cancelled.

## API

Project-owned, under `/api/v1/orgs/{org}/projects/{project}`; the
organization lists take `?project=` repeated and hold only reached
projects. Objects carry `projectSlug`, and suites and runs carry `role`
and `can` (`suites.run`, `project.edit`), which the web uses as given.

- `GET /suites` (and `GET /api/v1/orgs/{org}/suites`): each with its
  latest default-branch run, pass rate and runs over 30 days, flaky and
  muted tests, median duration and runs running now. `?q=` searches name
  and source; `?status=` filters on the default branch's latest verdict.
- `GET /suites/{id}`, `PATCH /suites/{id}` (`name`, `defaultBranch`,
  `notify: { channelIds, everyBranch }`; `project.edit`).
- `GET /suites/{id}/tests?sort=flaky|failing|slowest|all&branch=&days=`:
  per test its runs, fail rate, flake rate, transitions, p50 and p95,
  last failure and mute.
- `POST /suite-runs` gains `ci.message`, `ci.pullRequest`, `ci.trigger`
  (`push`, `pull_request`, `schedule`, `manual`, `local`) and
  `ci.defaultBranch`. `onlyFailed` without `rerunOf` means "the previous
  attempt of this build".
- `GET /suite-runs` (and the organization's): `suite`, `branch` (a prefix),
  `commit` (a prefix), `trigger`, `status`; counts for running runs in one
  query.
- A run carries `suite`, `location`, `trustPolicy`, `rerunOf`,
  `onlyFailed`, `stoppedBy` (`person`, `api_key`, `ci`, `max_failures`,
  with a name), `baseline`, `prioritized` (how many tests went first, and
  from which run), `fingerprint`, and `counts.muted`. Each unit carries
  `runnerId` and `plannedMs`.
- `POST /suite-runs/{id}/cancel` takes `{ "ci": true }` when the CI job
  running `ferricheck run` was cancelled.
- `GET /suite-runs/{id}/tests`: each test gains `muted` and `onBaseline`
  (`passed`, `failed`, `absent`, or none without a baseline).
- `GET /tests/{id}` keeps a suite's and a browser check's tests; it gains
  `suiteId`, the mute, `branch` (the suite's default unless asked) and
  fail rate, transitions, p95 and the last failure. `POST /tests/{id}/mute`
  (`reason`, `days`, at most 90) and `DELETE /tests/{id}/mute`, both
  `suites.run`.
- `GET /resolve` answers an object's `path` under its project, so a link
  to a suite's run or test by id alone lands under its suite.
- The Set up CI page reads the project's trust policies and suites; it
  needs no endpoint of its own.

## CLI

- `ferricheck run` reads the commit subject, pull request, trigger and
  default branch from GitHub (its event file), GitLab and Buildkite, or
  from git locally; on a pull request it reports the PR's head commit, not
  the merge commit.
- On a re-attempt it reruns only the failed tests; `--rerun-all` runs
  everything. SIGTERM cancels the run as Ctrl-C does, recorded as by CI.
- `--github-status` posts a commit status (`ferricheck/<suite>`) and
  `--pr-comment` writes one comment per pull request and suite, edited on
  each run, both with `GITHUB_TOKEN`. It pages GitHub's comments 100 at a
  time and stops when `x-ratelimit-remaining` reaches 0, saying so: a
  status not posted never fails the run.
- `--fail-on-flaky` exits 1 when any test was flaky.
- It prints "2 muted tests failed" beside the counts, and the run's URL
  under its suite.

## MCP

`start_suite_run` keeps its shape. `list_suite_runs` gains `suite`;
`list_suites` and `list_suite_tests` (flaky, failing, slowest) are new, and
`mute_test` and `unmute_test` take a reason and days. Descriptions name
suites by their source.

## Pages

```
Suites                                                         (section page)
Test suites run from CI, spread across your locations' runners.
 Suites   Runs
---------------------------------------------------------------------------
Every suite this project runs, by its default branch.   [Search] [Set up CI]
| Status     Suite            Source           Pass rate  Flaky  Median  Last run |
| * Failing  Checkout e2e     acme/web:e2e     96.1%      3      4m 12s  3m ago   |
```

- **Suites** `/$org/$project/suites` and `/$org/suites`: a section page
  with two tabs, Suites (default) and Runs. Suites lists suites with
  status on the default branch first; at organization level a Project
  column and facet. Its toolbar's action is Set up CI (at organization
  level it asks which project). Empty, its EmptyState is the setup
  guide's first step with Set up CI.
- **Runs** `/suites/runs`: every run of every suite, newest first, with a
  Suite facet, the status segment (All, Running, Failed, Passed,
  Cancelled) and a branch search.
- **Set up CI** `/$org/$project/suites/setup`: instructions plus live
  state, like Add a runner, as SettingsCards. Whether a trust policy
  exists (New trust policy opens the policy form), provider tabs (GitHub
  Actions, GitLab CI, Buildkite) with the job file naming the project and
  using OIDC where a policy trusts that provider (an API key otherwise),
  then "Waiting for the first run", which turns into a link when a run
  arrives.
- **Suite** `/$org/$project/suites/$suiteId`, a detail page: status lead
  (the default branch's latest run), name, meta (source in mono, default
  branch, last run); one condition ("main is failing since 4f2c1aa, 2
  hours ago", or "2 tests are muted"); StatStrip (Pass rate on main,
  Flaky tests, Median duration, Runs, each over 30 days); tabs **Runs**
  (default: status segment, branch search), **Tests** (sort Flaky,
  Failing, Slowest, All; Mute and Unmute), **Settings** (name, default
  branch, notifications; read-only without `project.edit`).
- **Run** `/$org/$project/suites/$suiteId/runs/$runId`: the run detail as
  before, named by commit subject, with Rerun failed (primary when tests
  failed) and Rerun and Cancel; the verdict says how many failures are new
  against the baseline; the rail links location, tunnel, environment,
  trust policy and the CI build. Tabs **Tests** (default; New failure,
  Failing on main, Muted badges) and **Units** (planned against actual,
  the runner linked).
- **Visual review** `.../runs/$runId/visual`.
- **Test** `/$org/$project/suites/$suiteId/tests/$testId`: rates, the mute
  (who, why, until) with Mute or Unmute, history by run. A browser
  check's test is at `/$org/$project/checks/$checkId/tests/$testId`.

The Runs tab at section level and a suite's Runs tab put the status
segment, branch search and Project facet in a FilterBar under the panel's
toolbar, as a tunnel's Traffic does, so neither row wraps at 1280.

Permissions come from `can`: without `suites.run`, Rerun, Cancel and Mute
are hidden and the Tests tab says "Only project members who can run
suites mute tests."; without `project.edit` Settings is read-only.

## Flows

- **First run.** Suites, Set up CI, "No trust policy yet: Create one for
  GitHub" (the existing form, with ID claims suggested), back on setup the
  GitHub tab shows the workflow with `id-token: write` and `ferricheck run
  --project web`; push; "Waiting for the first run" becomes "acme/web:e2e
  ran 412 tests on main: passed".
- **A red pull request.** The PR comment says "2 failed (1 new, 1 failing
  on main too), 1 flaky" with links; the run's Tests tab, filtered to
  Failed, badges each; Rerun failed starts a run of those two.
- **A flaky test.** Suite, Tests, sorted Flaky: "flaky in 7 of 120 runs
  on main"; Mute for 14 days with a reason; runs stay green, its attempts
  still recorded, the suite's condition says "1 test is muted".

## Tests

- `tests/suites.rs`: a source's first run makes its suite and the second
  joins it; the baseline is the last settled default-branch run;
  `onBaseline` tells new failures from old; flake rate and transitions;
  a branch prefix matches; two legs with one build id and different
  browsers are two runs, a retried request the same run; a re-attempt
  reruns only what had no final pass across the chain; failed tests go
  into the first unit; a muted failing test leaves the run passed and
  does not count toward `maxFailures`; a default-branch failure tells a
  channel once and its recovery once, and that channel cannot be deleted.
- `crates/ferricheck/tests/run.rs`: SIGTERM cancels the run as by CI; a
  re-attempt runs only the failed tests; `--github-status` and
  `--pr-comment` against a stub of GitHub's API.
- `e2e.rs`: a suite run through the CLI lands on its suite.
- `web/e2e/suites.test.ts`: the suite page with its stats and runs, Rerun
  failed, muting from the Tests tab, Set up CI, and a viewer and a guest.

## Not in this work

- Artifact retention shorter for passing tests than failing ones: a later
  data-controls change.
- GitLab merge request notes and Buildkite annotations.
- "Same commit saw both outcomes" as a third flake number, until reruns of
  one commit are common.
