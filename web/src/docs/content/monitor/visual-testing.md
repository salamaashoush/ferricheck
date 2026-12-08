---
summary: Screenshot comparisons against baselines, reviewed and approved per branch.
---

Every `toHaveScreenshot` a suite's tests or a browser check's script call
is recorded with the test attempt that made it: the screenshot's name, what
it found (passed, changed, new, or missing when no stable screenshot could
be taken), the share and number of pixels that differ, the thresholds it
was judged by, and the screenshot taken, its baseline and the image marking
their differences. The images are kept in the organization's blob store by
content, so a screenshot that matches one already kept costs nothing.

## Where baselines live

A project chooses in its settings, General, Visual testing (or `PUT
/api/v1/orgs/{org}/projects/{project}/visual/settings`):

- **In the repository** (the default): suites ship the snapshots they
  commit, as a local `ferridriver test` would find them, and a run shows
  each comparison. Baselines change by committing new ones made with
  `ferridriver test --update-snapshots`; nothing is approved in ferricheck.
- **Managed by ferricheck**: baselines are kept per test, screenshot name,
  browser, platform and branch, and approved in review. A run on a branch
  compares against that branch's baseline for each screenshot, or the
  default branch's when the branch has none yet. The runner fetches them
  before ferridriver starts and points `expect.toHaveScreenshot.pathTemplate`
  into the job's own directory, so the suite's own screenshot template and
  any committed screenshots are not used; `toMatchSnapshot` and aria
  snapshots stay in the repository either way.

With managed baselines, a screenshot without one is recorded as new and its
test passes; set "A screenshot with no baseline" to fail its test instead,
so a run cannot pass until each new screenshot is approved. Switching a
project to managed baselines starts with none: every screenshot is new
once.

## Reviewing

A run with screenshots to look at says so on its page, linked to its visual
review (`/{org}/{project}/suites/{suite}/runs/{run}/visual`, and
`/{org}/{project}/checks/{check}/visual`
for a browser check's recent changes). The review lists the screenshots
that changed, are new or could not be taken beside a diff viewer: side by
side, the actual over the baseline with an opacity, a slider between them,
or the diff, each zoomed and panned together. `j` and `k` move between
screenshots, `[` and `]` cycle view modes, `+`, `-`, `0` (fit) and `1` (1:1
native pixels) zoom, `g` toggles the 1px pixel grid, `l` toggles the 1:1
pixel loupe (showing magnified RGBA samples and per-channel deltas under the
cursor), `m` toggles interactive draw-to-mask mode, `f` opens the fullscreen
lightbox, `a` approves and `r` rejects the open one, and `x` selects it for a
decision on several at once.

### Interactive draw-to-mask ignore regions

When a screenshot changes only because of a dynamic clock, ad slot, or avatar,
press `m` (or click **Mask** in the viewer toolbar) to draw rectangular ignore
regions directly on top of the image:

- Drag on the screenshot to add a pixel-coordinate ignore rectangle; existing
  masks appear as labeled overlays you can delete individually.
- A **contextual mask bar** appears while editing to show the count of pending
  regions, undo or clear drafts, and save the updated mask list onto the check
  or visual baseline configuration.
- Pair draw-to-mask mode with `1` (1:1 native zoom), `g` (1px pixel grid), and
  `l` (the 1:1 pixel loupe) to align mask edges to exact pixel boundaries.

- **Approving** makes the screenshot the baseline for its branch, recording
  who approved it, how and when; the next run on that branch compares
  against it.
- **Rejecting** keeps the baseline and marks the change as a regression.
  The same image seen again on that branch stays rejected, as an approved
  one would stay approved, so a retry or a second run of one commit needs
  no second decision.
- Every decision is in the audit log (`visual.approved`, `visual.rejected`,
  `visual.merged`).

Approving needs the member role in the project and, for an API key or an
agent, the `visual:approve` scope, which members hold by default. An agent
always confirms first: the first call changes nothing and answers `428` with
the plan and a token, as a deploy that deletes does. An API key confirms
when it decides more than ten screenshots at once. The MCP tools are
`list_visual_changes`, `review_visual_changes` and `merge_visual_baselines`.

## Branches and CI

`ferricheck run` prints where the run's screenshots stand and the review's
address:

```text
screenshots: 24 compared, 2 changed, 1 new; 3 to review at https://ferricheck.example.com/acme/web/suites/e2e/runs/01a1.../visual
```

`--visual-changes fail` (the default) fails the command while any
screenshot is unreviewed, rejected or missing, even when every test
passed. `--visual-changes pass` lets a run through whose only failures are
screenshot comparisons, still printing what is left to review, for
pipelines that review changes before merging rather than before the run
goes green.

Once a branch is merged, move its baselines onto the default branch, where
every other branch then finds them:

```bash
ferricheck visual merge --project web --branch feature/checkout
```

`--dry-run` prints what would move. It is `POST
/api/v1/orgs/{org}/projects/{project}/visual/merge` with `{ "branch" }`;
an API key needs `visual:approve`, and a CI trust policy can grant it. A
GitHub Actions job merging a pull request's baselines when it merges:

```yaml
on:
  pull_request:
    types: [closed]
jobs:
  baselines:
    if: github.event.pull_request.merged
    runs-on: ubuntu-latest
    env:
      FERRICHECK_URL: https://ferricheck.example.com
      FERRICHECK_ORG: acme
      FERRICHECK_API_KEY: ${{ secrets.FERRICHECK_CI_KEY }}
    steps:
      - run: ferricheck visual merge --project web --branch "${{ github.event.pull_request.head.ref }}"
```

## Browser checks

A browser check's script takes screenshots the same way, and its baselines
are always kept here, on the project's default branch. Its first screenshot
becomes the baseline by itself, recorded as approved by ferricheck, since
nobody reviews a monitor's first run before its second. After that, the
check's Visual comparisons settings decide:

- **When a screenshot changes**: fail the run, which opens an incident as
  any failure does once the check's failure threshold is reached, or record
  it for review and let the run pass. A failing monitor keeps failing until
  the change is approved or the page goes back to its baseline.
- **Masked regions**: selectors painted over before every screenshot, for
  clocks, ads and anything else that changes from run to run, added to the
  masks a call names itself.
- **Allowed difference**, **allowed pixels** and **colour tolerance**: the
  share of pixels and the number of pixels that may differ, and how far one
  pixel's colour may drift (0 to 1, pixelmatch's YIQ distance; anti-aliased
  edges never count). A call's own `maxDiffPixelRatio`, `maxDiffPixels` or
  `threshold` wins over them for that screenshot.

## Baselines that hold across workers

A screenshot is only comparable with one rendered the same way, so the
platform is part of a baseline's key: the operating system the browser
runs on (`linux` inside a sandbox, whatever the host) and the
architecture, as `linux-x64` or `darwin-arm64`. A pool of mixed
architectures keeps a set of baselines for each; give workers labels and
runs `--label` to keep a suite on one. What else must match between the
worker that recorded a baseline and the one comparing against it:

- **The browser and its build.** Runners with the same ferridriver release
  run the same browser builds; upgrade a pool's workers together.
- **Fonts and how they are drawn.** The runner and job images install the
  same font families and draw text with grayscale antialiasing and no
  hinting (`docker/fonts.conf`); a runner installed by hand should do the
  same.
- **The page holding still.** `toHaveScreenshot` disables CSS animations and
  transitions and hides the caret by default, and waits for two
  screenshots in a row to agree. Mask what changes by itself, and allow a
  small `maxDiffPixelRatio` (0.001 to 0.01) for pages whose images are
  re-encoded.
- **The viewport and device scale.** Set them in the suite's config or the
  check's browser context rather than relying on a machine's defaults.

Comparisons are kept with their runs, for the organization's run
retention; a baseline's image and every image a kept comparison shows
outlive the 30-day sweep of unused blobs.
