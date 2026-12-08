import { SITE_META } from "#/components/meta";
import { C } from "#/components/parts";
import type { SitePage } from "#/components/product-page";

const BROWSER_SCRIPT = `await page.goto("https://shop.example.com/");
await page.getByRole("link", { name: "Sign in" }).click();
await page.getByLabel("Email").fill("salama@example.com");
await page.getByLabel("Password").fill(process.env.SHOP_PASSWORD);
await page.getByRole("button", { name: "Sign in" }).click();
const account = page.getByRole("heading", { name: "Your account" });
await expect(account).toBeVisible();`;

const DECLARATION = `project = "storefront"

[[check]]
key = "api-health"
name = "API health"
kind = "http"
intervalSeconds = 60
locations = ["eu-west"]
config = { url = "https://api.example.com/health", assertions = [
  { source = "status_code", comparison = "equals", target = "200" },
  { source = "json_body", property = "$.status", comparison = "equals", target = "ok" },
] }

[[check]]
key = "checkout"
name = "Checkout"
kind = "browser"
intervalSeconds = 600
locations = ["eu-west", "us-east"]
config = { scriptFile = "checks/checkout.test.ts" }`;

const RUN_POLICY = `[[check]]
key = "checkout"
name = "Checkout"
kind = "browser"
intervalSeconds = 600
locations = ["eu-west", "us-east"]
runStrategy = "parallel"
locationQuorum = 2
retries = 2
retryDelaySeconds = 10
retryBackoff = "exponential"
retryElsewhere = true
config = { scriptFile = "checks/checkout.test.ts" }`;

const SUITE_OUTPUT = `listed 214 tests with ferridriver test
shipped 3120 files (4 new, 18 KiB)
suite run 01a1645f-6cc9-7163-a2aa-f987e12bb7ff: 214 tests in 12 units on eu-pool
  passed   tests/cart.spec.ts › adds to cart  812 ms
  retry    tests/checkout.spec.ts › pays  30012 ms: Test timeout of 30000ms exceeded
  flaky    tests/checkout.spec.ts › pays  2210 ms
  ...
passed: 214 tests: 211 passed, 1 flaky, 0 failed, 2 skipped`;

const CI_JOB = `e2e:
  runs-on: ubuntu-latest
  permissions:
    contents: read
    statuses: write
    pull-requests: write
  env:
    FERRICHECK_ORG: acme
    FERRICHECK_PROJECT: web
    FERRICHECK_API_KEY: \${{ secrets.FERRICHECK_CI_KEY }}
    GITHUB_TOKEN: \${{ github.token }}
  steps:
    - uses: actions/checkout@v4
    - run: npm ci
      working-directory: e2e
    - name: Run the suite on ferricheck
      working-directory: e2e
      run: >
        ferricheck run --location eu-pool --env BASE_URL
        --max-failures 20 --reporter junit=results.xml
        --github-status --pr-comment`;

const SESSION_CI = `ferricheck session open --kind cdp --location eu-west > session.url &
until [ -s session.url ]; do sleep 1; done
ferridriver test --connect "$(head -1 session.url)"
kill %1`;

const HELM = `kubectl create secret generic ferricheck-keys \\
  --from-literal=secret-key="$(openssl rand -base64 32)" \\
  --from-literal=database-url=postgres://ferricheck:...@postgres:5432/ferricheck
helm install ferricheck deploy/helm/ferricheck \\
  --set secrets.existingSecret=ferricheck-keys \\
  --set publicUrl=https://ferricheck.example.com \\
  --set storage.url=s3://ferricheck-artifacts/prod`;

/** Every product page and the self-hosting page, keyed by path, with the app origin in its commands. */
export function sitePages(origin: string): Record<string, SitePage> {
  const runner = `FERRICHECK_URL=${origin} \\
FERRICHECK_LOCATION_KEY=fcl_... \\
FERRICHECK_RUNNER_WORK_DIR=/var/lib/ferricheck \\
FERRICHECK_ALLOW_PRIVATE_TARGETS=true \\
ferricheck-runner run`;
  const tunnel = `FERRICHECK_URL=${origin} \\
FERRICHECK_TUNNEL_KEY=fct_... \\
ferricheck-tunnel --name office`;
  const mcpAdd = `claude mcp add --transport http ferricheck ${origin}/mcp`;

  const pages: SitePage[] = [
    {
      path: "/product/monitoring",
      ...SITE_META["/product/monitoring"]!,
      eyebrow: "Monitoring",
      title: "Checks for the API, the page and the journey that pays for both.",
      lede: "Fourteen kinds of check on a schedule, from our locations or from inside your network. Browser checks are scripts or BDD features run in Chromium, Firefox, WebKit and Lightpanda.",
      docs: { path: "/docs/monitor/checks", label: "How checks work" },
      opening: { shot: "checks" },
      features: [
        {
          title: "A browser check is a script, not a recording you cannot read",
          body: (
            <>
              <p>
                Write the journey by hand, record it locally with <C>ferricheck record</C> or in a remote browser, or
                describe it and watch the agent write it in a live browser. Whichever way it starts, what runs on the
                schedule is a plain script: a model never sits in the path of a run.
              </p>
              <p>
                Each browser call is a step on the run page with its timing. <C>check.metric()</C> records a number and
                a budget on it fails the run.
              </p>
            </>
          ),
          artefact: { code: { title: "checks/sign-in.ts", language: "typescript", code: BROWSER_SCRIPT } },
          more: { path: "/docs/monitor/browser-checks", label: "Browser checks" },
        },
        {
          title: "When it fails, you get the run, not a guess",
          body: (
            <p>
              A failed run keeps the step that failed, a screenshot, the trace, a video of each attempt and the network
              log, by a policy you set per check. On request, an AI diagnosis reads them and says what broke.
            </p>
          ),
          artefact: { shot: "run" },
          more: { path: "/docs/monitor/checks", label: "Runs and evidence" },
        },
        {
          title: "From inside your network, with nothing opened inbound",
          body: (
            <>
              <p>
                A private location is a set of runners you start with one key. They call out over HTTPS and take work,
                so a check reaches what the internet cannot. A location can be kept to the projects that belong there.
              </p>
              <p>
                A tunnel is the lighter way in: the check runs at a shared location and its connections leave through an
                agent in your network, held to an allowlist.
              </p>
            </>
          ),
          artefact: {
            codes: [
              { title: "A runner in your network", language: "shell", prompt: true, code: runner },
              { title: "Or a tunnel agent", language: "shell", prompt: true, code: tunnel },
            ],
          },
          more: { path: "/docs/monitor/private-locations", label: "Private locations" },
        },
        {
          title: "A failure has to earn its incident",
          body: (
            <p>
              A failed attempt can be retried, after a delay and from another location. An incident opens only after the
              failure threshold, at as many locations as the quorum asks. A run the platform could not judge, a lost
              runner or a browser that did not start, is retried elsewhere and never counts against the check.
            </p>
          ),
          artefact: { code: { title: "ferricheck.toml", language: "toml", code: RUN_POLICY } },
          more: { path: "/docs/monitor/unjudged-runs", label: "Runs not judged" },
        },
      ],
      specsTitle: "What a check can be told.",
      specs: [
        {
          name: "Check kinds (14)",
          value:
            "HTTP, multistep API, heartbeat, browser, performance, accessibility, audit, heap, MCP, LLM, WebMCP, TCP, DNS and SSL certificate.",
        },
        {
          name: "Browsers",
          value:
            "Chromium, Firefox, WebKit and Lightpanda. One check can name several and gets a result for each engine.",
        },
        {
          name: "Emulation",
          value:
            "Device, viewport, locale, time zone, geolocation, permissions, user agent, colour scheme and reduced motion.",
        },
        {
          name: "Network & Web Bot Auth",
          value:
            "Extra headers, HTTP credentials, proxies, Chromium throttling, and RFC 9421 Ed25519 Web Bot Auth signatures with public key directories for WAFs and CDNs.",
        },
        {
          name: "Starting state",
          value:
            "Start signed in from a sealed storage state, replay recorded responses from a HAR archive, and read one-time codes with totp().",
        },
        {
          name: "Evidence",
          value:
            "Trace, video and screenshot, each kept always, on failure, on retry or never, and a HAR archive of the run.",
        },
        {
          name: "Visual comparisons",
          value:
            "Screenshots compared against baselines with interactive draw-to-mask ignore regions, a 1:1 pixel loupe and 1px pixel grid, reviewed and approved in the app.",
        },
        {
          name: "SLOs & change events",
          value:
            "Multi-window, multi-burn-rate SLOs declared in the app or via [[slo]] in ferricheck.toml, with deploy and feature-flag change events overlaid on every chart.",
        },
        {
          name: "Variables and secrets",
          value:
            "Read by name per check, environment, project or organization. Secrets are encrypted and redacted from everything a run reports.",
        },
        {
          name: "Scheduling",
          value:
            "At each location in turn or all at once, with maintenance windows and mutes that hold alerts rather than drop them.",
        },
        {
          name: "Saved views",
          value:
            "Checks, runs, incidents, suite runs and sessions saved with their filters, sort and columns, yours or the project's, one of them your default.",
        },
      ],
      closing: "Put a check on the journey that matters.",
    },
    {
      path: "/product/incidents",
      ...SITE_META["/product/incidents"]!,
      eyebrow: "Incidents and on-call",
      title: "From a failing check to a customer who knows, in one product.",
      lede: "A check that keeps failing opens an incident, pages by your escalation policy and can say so on a status page. The on-call tool is not a second subscription.",
      docs: { path: "/docs/respond/alerts", label: "How alerting works" },
      opening: { shot: "incident" },
      features: [
        {
          title: "Routes decide who hears, policies keep paging until someone does",
          body: (
            <>
              <p>
                A route sends a project&rsquo;s incidents, the checks with a tag, or one check, at the severities you
                choose, to a channel or an escalation policy. What no route covers goes to a fallback, so nothing is
                silently dropped.
              </p>
              <p>
                A policy pages in steps: people, whoever is on call in a schedule, or channels. It can repeat, and an
                acknowledgement that times out pages again.
              </p>
            </>
          ),
          artefact: {
            code: {
              title: "Terminal",
              language: "shell",
              prompt: true,
              code: `ferricheck oncall list\nferricheck incidents list\nferricheck incidents get 42\nferricheck incidents attach 42 --to 43\nferricheck incidents resolve 42 --not-an-incident`,
            },
          },
          more: { path: "/docs/respond/alerts", label: "Routes, policies and schedules" },
        },
        {
          title: "Acknowledge from wherever the page reached you",
          body: (
            <p>
              The link in an email, a push notification or a chat message acknowledges or resolves without signing in,
              for the person it was sent to. An acknowledgement in PagerDuty, Jira Service Management or incident.io
              comes back and stops the escalation here.
            </p>
          ),
          artefact: {
            code: {
              title: "Ask your agent",
              code: "Acknowledge INC-42 in acme, attach the payments incident to it, and tell me who is on call for storefront tonight.",
            },
          },
          more: { path: "/docs/respond/incident-tools", label: "Incident tools" },
        },
        {
          title: "A status page that follows the incident",
          body: (
            <p>
              Publish a report from the incident, name the components it affects and post updates from investigating to
              resolved. Components can draft or publish a report on their own when their checks fail. Readers subscribe
              by email, webhook or feed, and the page can live at your own domain.
            </p>
          ),
          artefact: { shot: "status" },
          more: { path: "/docs/respond/status-pages", label: "Status pages" },
        },
        {
          title: "The agent investigates while the pager is still ringing",
          body: (
            <>
              <p>
                As an incident opens, ferricheck&rsquo;s agent reads the failing runs, tests the check again where it
                failed, looks at the page in a browser and checks what changed. It posts what it found on the timeline:
                the application broke, the check drifted, the network failed or the run was flaky, how sure it is, and
                the evidence.
              </p>
              <p>
                It proposes the repair, the attachment to another incident or the status update, and a person approves
                each. A project can let it repair checks, or work the incident end to end, on its own.
              </p>
            </>
          ),
          artefact: {
            code: {
              title: "On the timeline",
              code: 'ferricheck agent\nCheck drift, 90% sure. The button the script clicks was renamed from "Buy now" to "Add to cart" on Tuesday; the page itself works. Proposed: update the check\'s locator, tested passing from eu-west.',
            },
          },
          more: { path: "/docs/monitor/agent", label: "The incident agent" },
        },
        {
          title: "The postmortem is written where the timeline is",
          body: (
            <p>
              A resolved incident&rsquo;s postmortem holds its summary, impact, root cause, key events from the timeline
              and follow-ups with owners and due dates. Published, it appears under the report on the status page.
            </p>
          ),
          artefact: {
            code: {
              title: "Ask your agent",
              code: "Draft the postmortem for INC-42 from its timeline. Add a follow-up to raise the payment client's timeout, owned by me, due Friday.",
            },
          },
          more: { path: "/docs/respond/incidents", label: "Incidents and postmortems" },
        },
      ],
      specsTitle: "Everything between the failure and the write-up.",
      specs: [
        {
          name: "Channels",
          value:
            "Email, Slack, Microsoft Teams, Discord, signed webhooks, PagerDuty, Jira Service Management, incident.io, ServiceNow and Jira.",
        },
        {
          name: "On-call schedules",
          value:
            "Rotations with a shift length and weekly hours, overrides, taking cover for a shift, and your shifts in your own calendar.",
        },
        {
          name: "How people are paged",
          value:
            "Email, browser push, SMS and voice call (with reply or keypress acknowledgement), at once or after a delay, set by each person.",
        },
        {
          name: "Severity routing",
          value: "Routes by severity, tag or check, and routes for locations, runners and tunnels going offline.",
        },
        {
          name: "Delivery log",
          value:
            "Every alert sent, every attempt and what the far end answered. A failed delivery retries and can be sent again.",
        },
        {
          name: "Grouping & cooldown reopen",
          value:
            "Related failures group into one incident automatically, flapping checks reopen within a configurable cooldown instead of paging twice, and separate incidents attach to one active outage.",
        },
        {
          name: "SLOs & burn-rate alerts",
          value:
            "Availability and latency-budget SLOs with Google SRE multi-window burn-rate rules, declared in the app, Terraform or [[slo]] in ferricheck.toml.",
        },
        {
          name: "Change events",
          value:
            "6 signed inbound webhook providers (GitHub, GitLab, Vercel, Argo CD, LaunchDarkly, generic), CLI or ferricheck deploy --record-change, overlaid on check charts and incident timelines.",
        },
        {
          name: "Maintenance",
          value: "Windows per project or organization, announced on a status page and moved along at their times.",
        },
        {
          name: "SLA reports",
          value: "Availability against a target by check and by tag, with the error budget left, exported as CSV.",
        },
        {
          name: "Share links",
          value:
            "A run, a suite run, an incident or a session's recording opened by a vendor or a customer without an account, read only, until the link expires or is revoked.",
        },
        {
          name: "Status page",
          value:
            "Your logo, accent and time zone, a verified custom domain, and subscribers by email, webhook or feed.",
        },
      ],
      closing: "Route your first alert.",
    },
    {
      path: "/product/test-suites",
      ...SITE_META["/product/test-suites"]!,
      eyebrow: "Test suites",
      title: "The suite you already have, on workers you do not have to run.",
      lede: (
        <>
          <C>ferricheck run</C> takes a suite of specs or Cucumber features as it is, spreads it across a
          location&rsquo;s workers and exits with its verdict. The engine runs TypeScript without Node.
        </>
      ),
      docs: { path: "/docs/automate/test-suites", label: "How suites run" },
      opening: { shot: "suite-run" },
      features: [
        {
          title: "One command lists it, ships it and follows it",
          body: (
            <>
              <p>
                It lists the suite locally, uploads only the files the project does not have yet, starts the run and
                prints each result as it is recorded. A spec is a ferridriver test file, unchanged from what Playwright
                runs.
              </p>
              <p>Exit 0 passed, 1 failed, 3 not judged. Ctrl-C, or a CI job being cancelled, cancels the run.</p>
            </>
          ),
          artefact: { code: { title: "ferricheck run", code: SUITE_OUTPUT } },
          more: { path: "/docs/automate/test-suites", label: "ferricheck run" },
        },
        {
          title: "Flaky tests are counted, not argued about",
          body: (
            <p>
              A test that passed on a retry is marked flaky, and its flake rate is read across runs of the default
              branch. Mute one with a reason and it still runs but fails nothing. A pull request&rsquo;s failures are
              marked new or already failing on the default branch.
            </p>
          ),
          artefact: { shot: "suite-run" },
          more: { path: "/docs/automate/test-suites", label: "Suite health" },
        },
        {
          title: "A retried job reruns what failed",
          body: (
            <p>
              On GitHub Actions and Buildkite a re-attempt of a build runs only the tests the attempt before left
              without a final pass. The run posts a commit status and keeps one comment on the pull request, with a
              JUnit report for the CI&rsquo;s test tab.
            </p>
          ),
          artefact: { code: { title: ".github/workflows/e2e.yml", language: "yaml", code: CI_JOB } },
          more: { path: "/docs/automate/ci-without-api-keys", label: "CI without API keys" },
        },
        {
          title: "Against staging, or a laptop",
          body: (
            <p>
              Run at a private location inside your network, or pass <C>--tunnel</C> and the tests&rsquo; connections
              leave through an agent there. <C>--tunnel</C> alone opens one from the machine you are on, for the length
              of the run.
            </p>
          ),
          artefact: {
            code: {
              title: "Terminal",
              language: "shell",
              prompt: true,
              code: `ferricheck run --location eu-pool --tunnel office\nferricheck run --tunnel`,
            },
          },
          more: { path: "/docs/monitor/tunnels", label: "Tunnels" },
        },
      ],
      specsTitle: "What a run takes and gives back.",
      specs: [
        {
          name: "Suites & 17-module BDD",
          value:
            "JS/TS specs or Cucumber features backed by a 17-module built-in BDD step catalog. Migrate existing Playwright repos in one command with ferricheck migrate playwright.",
        },
        {
          name: "Browsers",
          value:
            "Chromium, Firefox, WebKit and Lightpanda, picked per run or per matrix leg, each leg a run of its own.",
        },
        {
          name: "Reports & exports",
          value:
            "CTRF, SARIF v2.1.0, standalone HTML, JUnit, JSON, Markdown and blob exports, every attempt of a test folded into one.",
        },
        {
          name: "GitHub & GitLab feedback",
          value:
            "GitHub Check Runs with failure annotations, commit statuses and PR comments, plus GitLab commit statuses and MR notes.",
        },
        {
          name: "Failure clusters",
          value:
            "Recurring failures across runs are grouped automatically by normalized error signature so one broken dependency or selector surfaces as one cluster.",
        },
        {
          name: "Stopping early",
          value: "--max-failures stops handing out tests, and tests that failed last time go first.",
        },
        {
          name: "Secrets",
          value: "--env hands the suite a variable or secret by name. Secrets are redacted from every event and trace.",
        },
        {
          name: "CI identity",
          value: "GitHub Actions, GitLab CI and Buildkite can exchange the job's OIDC token, so no API key sits in CI.",
        },
        {
          name: "Visual testing",
          value:
            "toHaveScreenshot baselines kept per branch, reviewed with interactive draw-to-mask ignore regions, a 1:1 pixel loupe and 1px pixel grid, and merged with the branch.",
        },
        {
          name: "Notifications",
          value: "A suite tells its channels when the default branch starts failing and when it recovers.",
        },
        {
          name: "From an agent",
          value: "run_suite_files runs specs an agent wrote inline, with no checkout and no local browser.",
        },
      ],
      closing: "Point your suite at a worker.",
    },
    {
      path: "/product/browser-sessions",
      ...SITE_META["/product/browser-sessions"]!,
      eyebrow: "Browser sessions",
      title: "A browser for your agent, that your team can watch.",
      lede: "A session is a Chromium, Firefox, WebKit or Lightpanda browser on a runner that an agent drives over MCP, a CI job over CDP, or a person in the live view. People see it live, take over when the agent asks, and replay it afterwards. It is built for your own and internal apps, QA agents and CI.",
      docs: { path: "/docs/monitor/browser-sessions", label: "How sessions work" },
      opening: { shot: "session" },
      features: [
        {
          title: "Open one from a tool call, a command or a request",
          body: (
            <>
              <p>
                <C>create_session</C> over MCP, <C>ferricheck session open</C>, or one POST. The answer is a connect
                URL: a DevTools endpoint for Playwright-compatible clients, or an MCP server for that one browser.
              </p>
              <p>A request is answered within seconds: a session opens, or the answer says when to try again.</p>
            </>
          ),
          artefact: {
            code: {
              title: "A suite on a remote browser",
              language: "shell",
              code: SESSION_CI,
            },
          },
          more: { path: "/docs/monitor/browser-sessions", label: "Connecting" },
        },
        {
          title: "A person is one click away",
          body: (
            <p>
              Anyone in the project can watch the live view. One person controls it at a time, and the session&rsquo;s
              timeline records who took control from whom. When the agent needs a one-time code or a decision,{" "}
              <C>request_human</C> shows its instructions on the page and waits for the answer.
            </p>
          ),
          artefact: {
            code: {
              title: "Ask your agent",
              code: "Open a ferricheck session at eu-west on https://staging.example.com, sign in as the QA user, and reproduce the bug in the checkout form. Use request_human when you need the one-time code.",
            },
          },
        },
        {
          title: "Every session leaves a replay",
          body: (
            <p>
              Frames of the page, the pages each tab visited, the console and the network log. Credential headers and
              the values of a signed-in state are redacted as a check&rsquo;s are. An organization can turn replays off.
            </p>
          ),
          artefact: { shot: "session" },
        },
        {
          title: "Signed in from one run to the next",
          body: (
            <>
              <p>
                Give a session a profile and it starts signed in as the last session on that profile ended, then writes
                its cookies and storage back when it ends. Profiles are sealed with your organization&rsquo;s key; one
                session writes a profile at a time, and others may start from it read only.
              </p>
              <p>
                Send the browser out through your own HTTP or SOCKS5 proxy, its credentials held in a secret the agent
                only names.
              </p>
            </>
          ),
          artefact: {
            code: {
              title: "Terminal",
              language: "shell",
              prompt: true,
              code: `ferricheck session open --kind mcp --location eu-west --profile shop-admin \\\n  --proxy http://proxy.example.com:8080 --proxy-credentials PROXY_LOGIN`,
            },
          },
          more: { path: "/docs/monitor/browser-sessions", label: "Profiles and proxies" },
        },
        {
          title: "Signed in, and inside the network",
          body: (
            <p>
              Start a session from a sealed storage state, or save a live session&rsquo;s sign-in as one for checks and
              later sessions. The agent names the file and never handles the cookies. Name a tunnel and the browser
              reaches staging or a laptop through it.
            </p>
          ),
          artefact: {
            code: {
              title: "Terminal",
              language: "shell",
              prompt: true,
              code: `ferricheck session open --kind mcp --location eu-west \\\n  --browser-file qa-user --tunnel office --label ci_run=1234\nferricheck session end --all --label ci_run=1234`,
            },
          },
          more: { path: "/docs/monitor/tunnels", label: "Tunnels" },
        },
      ],
      specsTitle: "What a session is.",
      specs: [
        {
          name: "Browsers",
          value:
            "Chromium, Firefox, WebKit and Lightpanda, with live view (native Wayland on Chromium, Firefox and WebKit; Screencast everywhere), recordings, sign-ins, profiles, proxies, tunnels and a replay of console and network.",
        },
        {
          name: "Endpoints",
          value:
            "9 in-band session_* tools over /mcp, direct ferridriver MCP or live view on any engine, and CDP on Chromium for Playwright-compatible clients and agent frameworks.",
        },
        {
          name: "Lifetime",
          value:
            "Ends when ended, after its idle timeout, or at its time limit. A connected client or a keepalive holds it open.",
        },
        {
          name: "Connect URLs",
          value:
            "For tools that take a URL: scoped to one session and one endpoint, valid for up to an hour, stored as a hash.",
        },
        {
          name: "Labels",
          value: "Key and value pairs given at open, so a CI run finds its sessions and ends them together.",
        },
        {
          name: "Profiles",
          value:
            "Named sign-ins per project that sessions start from and write back, listed, renamed, cleared and deleted.",
        },
        {
          name: "Proxies",
          value: "HTTP or SOCKS5, per session; the credentials stay in a secret and never come back from the API.",
        },
        {
          name: "Recorder",
          value:
            "Record in the live view or locally with ferricheck record to turn browser actions into a TypeScript spec, Gherkin feature or browser check.",
        },
        {
          name: "Audit",
          value: "The audit log records who created, took control of, extended, connected to and ended each session.",
        },
        {
          name: "Isolation",
          value: "A location's runners can start each session in a sandbox: a container, or a pod on Kubernetes.",
        },
        { name: "Capacity", value: "A session holds one of a runner's browser slots, on our runners or on yours." },
        { name: "Retention", value: "An ended session and its replay are deleted after 30 days." },
      ],
      closing: "Give your agent a browser.",
    },
    {
      path: "/product/agents",
      ...SITE_META["/product/agents"]!,
      eyebrow: "Operated by your coding agent",
      title: "Every button in the product is also a tool call.",
      lede: "ferricheck serves an MCP server, a CLI and a REST API over the same roles and scopes. Anything one can do, the others can too, so the agent in your editor operates monitoring instead of reading a dashboard.",
      docs: { path: "/docs/get-started/with-an-agent", label: "Quickstart with an agent" },
      opening: {
        codes: [
          { title: "Terminal", language: "shell", prompt: true, code: mcpAdd },
          {
            title: "Then ask for a check",
            code: "Using the ferricheck MCP server, add an uptime check for https://example.com to project storefront in acme. Run it once with test_check and save it with create_check when it passes.",
          },
        ],
      },
      features: [
        {
          title: "Or let ferricheck's own agent write checks, triage incidents and run browser tasks",
          body: (
            <>
              <p>
                Describe a journey or an autonomous <C>task</C> workflow in a sentence. The agent opens a browser at one
                of your locations, walks the page while you watch, and either writes and verifies a check script or
                returns structured JSON validated against your output schema. Nothing is saved until you approve.
              </p>
              <p>
                Passwords stay on the runner: the agent asks for one by name and the runner types it. When a captcha or
                a code on your phone stands in the way, it asks, and you take over the browser and hand it back.
              </p>
            </>
          ),
          artefact: {
            code: {
              title: "Terminal",
              language: "shell",
              prompt: true,
              code: "ferricheck agent write 'Sign in and reach the orders page' --start https://shop.example.com --location eu-west --credential SHOP_PASSWORD",
            },
          },
          more: { path: "/docs/monitor/agent", label: "The agent" },
        },
        {
          title: "Any MCP client, signed in as you",
          body: (
            <>
              <p>
                The client opens ferricheck in your browser. You sign in, tick the organizations it may act in and
                choose what it may do. It then acts as you, within those scopes and your role.
              </p>
              <p>
                To scope a connection to one organization or one project, add its address: <C>/mcp/acme/storefront</C>.
              </p>
            </>
          ),
          artefact: {
            codes: [
              {
                title: "~/.cursor/mcp.json",
                language: "json",
                code: `{\n  "mcpServers": {\n    "ferricheck": { "url": "${origin}/mcp" }\n  }\n}`,
              },
              {
                title: "VS Code",
                language: "shell",
                prompt: true,
                code: `code --add-mcp '{"name":"ferricheck","type":"http","url":"${origin}/mcp"}'`,
              },
            ],
          },
          more: { path: "/docs/get-started/with-an-agent", label: "Connect your client" },
        },
        {
          title: "It cannot do what you did not grant",
          body: (
            <>
              <p>
                A tool outside the agent&rsquo;s scopes is not offered to it at all. A change that deletes checks
                answers with a plan and a confirmation token, and goes ahead only once you approve it.
              </p>
              <p>
                Admins can turn agents off, cap their scopes or allow only some clients, and the change applies to
                agents already connected.
              </p>
            </>
          ),
          artefact: {
            code: {
              title: "Ask your agent",
              code: "Deploy ferricheck.toml to storefront with dry_run first. Show me the plan before anything is deleted.",
            },
          },
          more: { path: "/docs/automate/agents", label: "What an agent may do" },
        },
        {
          title: "Monitoring is a file in the repository",
          body: (
            <p>
              <C>ferricheck deploy</C> makes a project match a <C>ferricheck.toml</C>: checks, <C>[[slo]]</C>{" "}
              objectives, variables, alert routes and maintenance windows — with <C>--record-change</C> to stamp a
              deployment change event automatically. <C>--dry-run</C> prints what would change, and{" "}
              <C>ferricheck export</C> writes the file from a project that already exists. Teams on Terraform manage the
              same, plus status pages, locations and SIEM destinations, with the 15-resource ferricheck provider.
            </p>
          ),
          artefact: { code: { title: "ferricheck.toml", language: "toml", code: DECLARATION } },
          more: { path: "/docs/automate/monitoring-as-code", label: "Monitoring as code" },
        },
        {
          title: "A CLI written for scripts",
          body: (
            <p>
              With <C>--output json</C> every command prints one document when it ends and logs to standard error. Exit
              0 is success, 1 failure, and 2 means nothing changed and a confirmation is wanted.{" "}
              <C>ferricheck skills</C> prints what an agent needs to drive it, as Markdown.
            </p>
          ),
          artefact: {
            code: {
              title: "Terminal",
              language: "shell",
              prompt: true,
              code: `curl -fsSL ${origin}/install.sh | sh\nferricheck login --url ${origin}\nferricheck test\nferricheck deploy --dry-run\nferricheck deploy --output json`,
            },
          },
          more: { path: "/docs/cli", label: "Every command" },
        },
      ],
      specsTitle: "What the agent is given.",
      specs: [
        {
          name: "129 MCP tools",
          value:
            "List, test, create, deploy and diagnose checks, manage SLOs and change events, work incidents, on-call, status pages, suites and sessions — filterable with ?toolsets=...&compact=true.",
        },
        {
          name: "9 in-band session tools",
          value:
            "Drive live browsers directly over /mcp with session_snapshot, session_extract, session_run_script, session_run_bdd, session_diagnostics, session_screenshot, session_search_page, session_webmcp_tools and session_webmcp_call.",
        },
        {
          name: "6 resources & 5 prompts",
          value:
            "Read run context, network traces, artifacts, session evidence, transcripts and incidents by URI, or invoke triage-incident, author-browser-check, draft-postmortem, heal-flaky-suite and audit-webmcp-site.",
        },
        {
          name: "Autonomous browser tasks",
          value:
            "Start Kind::Task browser workflows with optional JSON Schema structured output and per-run turn, time and cost budgets.",
        },
        {
          name: "Incidents & on-call",
          value:
            "Open, acknowledge, comment, attach, resolve, publish to a status page, draft postmortems, check schedules and inspect delivery logs.",
        },
        {
          name: "Suites & sessions",
          value:
            "Run specs inline or rerun a suite, list failing and flaky tests, mute with a reason, open browsers, ask a person for help and end sessions.",
        },
        {
          name: "Retries",
          value: "Tools that start work take an idempotency key, so a call that timed out is not done twice.",
        },
        {
          name: "Docs for agents",
          value: "Every docs page is Markdown at its address with .md, and llms.txt lists them all.",
        },
        {
          name: "CI & Terraform",
          value:
            "API keys or OIDC trust policies on GitHub Actions, GitLab CI and Buildkite, plus the 15-resource Terraform provider.",
        },
        { name: "Audit", value: "What a person, a key or an agent did is recorded in the organization's audit log." },
      ],
      closing: "Connect your agent.",
    },
    {
      path: "/self-hosting",
      ...SITE_META["/self-hosting"]!,
      eyebrow: "Self-hosting",
      title: "Run all of it yourself, or only the part that touches your network.",
      lede: "Source-available under FSL-1.1-ALv2 with public ghcr.io images, a one-command installer (ferricheck selfhost init --up), Docker Compose and a Helm chart. Or keep the hosted control plane and run only runners and tunnels inside your network.",
      docs: { path: "/docs/self-hosting/overview", label: "The pieces of an install" },
      opening: {
        codes: [
          {
            title: "Single-box quick start",
            language: "shell",
            prompt: true,
            code: `mkdir -p ~/ferricheck && cd ~/ferricheck\nferricheck selfhost init --up`,
          },
          {
            title: "Multi-replica Docker Compose",
            language: "shell",
            prompt: true,
            code: `cd deploy/compose\ncp .env.example .env     # the version, the domain, three secrets, SMTP\ndocker compose up -d`,
          },
        ],
      },
      features: [
        {
          title: "Five pieces, two of them yours already",
          body: (
            <>
              <p>
                The control plane is stateless apart from Postgres and the artifact store, so it runs as many replicas
                as you like and shares background work between them. Runners make only outbound HTTPS requests.
              </p>
              <p>
                It needs Postgres 18 or newer, and an S3-compatible bucket or a volume for artifacts. Separate slim
                binaries and images run each role — <C>ferricheck-server</C> for the control plane,{" "}
                <C>ferricheck-runner</C> for private locations, and <C>ferricheck-tunnel</C> for outbound tunnels — with
                a combined <C>ferricheck-selfhost</C> image for single-box installs.
              </p>
            </>
          ),
          artefact: {
            code: {
              title: "Public ghcr.io images",
              language: "shell",
              prompt: true,
              code: `docker pull ghcr.io/salamaashoush/ferricheck-server:latest\ndocker pull ghcr.io/salamaashoush/ferricheck-runner:latest\ndocker pull ghcr.io/salamaashoush/ferricheck-tunnel:latest\ndocker pull ghcr.io/salamaashoush/ferricheck-web:latest\ndocker pull ghcr.io/salamaashoush/ferricheck-job:latest`,
            },
          },
          more: { path: "/docs/self-hosting/overview", label: "Overview" },
        },
        {
          title: "Compose on one host",
          body: (
            <p>
              <C>deploy/compose</C> runs two control plane replicas, the web app, Postgres, an artifact store and Caddy
              in front, with a runner and the Docker sandbox on the same host or another. Caddy issues the certificate
              for your domain, and for a status page&rsquo;s custom domain once it is verified.
            </p>
          ),
          artefact: {
            code: {
              title: "The runner, on the same host or another",
              language: "shell",
              prompt: true,
              code: `docker compose -f compose.yaml -f runner.yaml up -d runner`,
            },
          },
          more: { path: "/docs/self-hosting/deploying", label: "Deploying" },
        },
        {
          title: "Helm on Kubernetes",
          body: (
            <p>
              The chart runs the control plane as a Deployment with two replicas and a disruption budget, readiness on{" "}
              <C>/readyz</C>, and an Ingress that sends runners and tunnel agents to the control plane. A runner can
              start each browser job in a pod of its own.
            </p>
          ),
          artefact: { code: { title: "Terminal", language: "shell", prompt: true, code: HELM } },
          more: { path: "/docs/self-hosting/deploying", label: "The Helm chart" },
        },
        {
          title: "Only the runners, inside your network",
          body: (
            <>
              <p>
                A private location is runners you start with a location key, as many as you like with one key. Rotate
                the key without stopping anything, drain a runner before an upgrade, and scale on the queue length it
                reports to Prometheus.
              </p>
              <p>A tunnel agent is lighter still: one process that opens only the connections its allowlist admits.</p>
            </>
          ),
          artefact: {
            codes: [
              { title: "A runner", language: "shell", prompt: true, code: runner },
              { title: "A tunnel agent", language: "shell", prompt: true, code: tunnel },
            ],
          },
          more: { path: "/docs/monitor/private-locations", label: "Private locations" },
        },
      ],
      specsTitle: "What operating it involves.",
      specs: [
        { name: "Architectures", value: "The images run browser checks on linux/amd64 and linux/arm64." },
        {
          name: "Database",
          value: "Postgres 18 or newer. A migrate step applies the schema once before the replicas start.",
        },
        {
          name: "Artifacts",
          value: "An S3-compatible bucket or a volume holds traces, videos, screenshots and replays.",
        },
        {
          name: "Sandboxes",
          value: "A runner can start each browser job in a container of its own, or a pod on Kubernetes.",
        },
        {
          name: "Health and metrics",
          value: "/readyz on the control plane, /healthz and /readyz on each runner, and Prometheus metrics on both.",
        },
        {
          name: "Secrets",
          value:
            "One operator key wraps each organization's data key. Rotation keeps earlier keys until values have moved.",
        },
        {
          name: "Sign-in",
          value:
            "Email and password with two-factor, GitHub and Google sign-in, single sign-on over OpenID Connect or SAML 2.0, and SCIM.",
        },
        {
          name: "AI features",
          value:
            "Failure explanations and the agent work with Anthropic, OpenAI-compatible endpoints (Ollama, vLLM, OpenRouter, LiteLLM), or Amazon Bedrock — configured server-wide or per organization in Settings → AI.",
        },
        {
          name: "License & limits",
          value:
            "Source-available under FSL-1.1-ALv2 with public ghcr.io images. Self-hosted installs run unrestricted with zero paywalls unless configured for cloud mode with FERRICHECK_EDITION=cloud.",
        },
        {
          name: "Audit & SIEM",
          value:
            "Stream organization audit logs continuously to Amazon S3, Splunk, Datadog, Elasticsearch or signed HTTPS webhooks.",
        },
        {
          name: "Runbooks",
          value: "Backup and restore, failover, upgrading, key rotation and capacity each have a page in the docs.",
        },
      ],
      closing: "Run it where your data has to stay.",
    },
  ];
  return Object.fromEntries(pages.map((page) => [page.path, page]));
}
