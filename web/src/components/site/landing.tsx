import { Link } from "@tanstack/react-router";
import { ArrowRight } from "lucide-react";
import type { ReactNode } from "react";
import { cn } from "cn";
import { Hydrated } from "#/components/app/hydrated";
import { SiteCode } from "#/components/site/code";
import { PRODUCT } from "#/components/site/nav";
import type { ProductPath } from "#/components/site/nav";
import { C, CROPPED, DocsLink, MoreLink, Section, SectionHeading, Shot } from "#/components/site/parts";
import { StartActions } from "#/components/site/shell";
import { Button } from "#/components/ui/button";

const PROMPT =
  "Using the ferricheck MCP server, add a browser check to project storefront in acme that signs in at https://shop.example.com and reaches checkout. Try it with test_check, and save it with create_check once it passes from eu-west.";

const CHECK_SCRIPT = `await page.goto("https://shop.example.com/");
await page.getByRole("link", { name: "Sign in" }).click();
await page.getByLabel("Email").fill("salama@example.com");
await page.getByLabel("Password").fill(process.env.SHOP_PASSWORD);
await page.getByRole("button", { name: "Sign in" }).click();
await page.getByRole("link", { name: "Checkout" }).click();
await expect(page.getByRole("button", { name: /^Pay/ })).toBeVisible();`;

const DECLARATION = `[[check]]
key = "checkout"
name = "Checkout"
kind = "browser"
intervalSeconds = 600
locations = ["eu-west", "us-east"]

[check.config]
scriptFile = "checks/checkout.ts"
browsers = ["chromium", "firefox", "webkit", "lightpanda"]`;

const COMPOSE = `mkdir -p ~/ferricheck && cd ~/ferricheck
ferricheck selfhost init --up`;

const KINDS: [name: string, what: string][] = [
  ["HTTP & Multistep", "requests, chained flows, assertions"],
  ["Browser", "scripted journeys across 4 engines"],
  ["Performance", "Core Web Vitals against budgets"],
  ["Accessibility", "axe-core WCAG audits"],
  ["Audit & Heap", "page hygiene & JS memory leaks"],
  ["MCP, LLM & WebMCP", "AI servers, models & browser tools"],
  ["Heartbeat", "cron jobs that must ping on time"],
  ["TCP & DNS", "ports, banners & record checks"],
  ["SSL certificate", "validity, chain, days to expiry"],
];

const TOOLS = [
  "list_checks",
  "test_check",
  "create_check",
  "deploy",
  "diagnose_run",
  "list_incidents",
  "acknowledge_incident",
  "who_is_on_call",
  "publish_incident",
  "post_status_update",
  "write_postmortem",
  "run_suite_files",
  "list_failing_tests",
  "mute_test",
  "create_session",
  "request_human",
];

function Hero({ origin }: { origin: string }) {
  return (
    <Section className="relative overflow-hidden" labelledBy="hero">
      <div aria-hidden="true" className="site-dots pointer-events-none absolute inset-x-0 top-0 h-[34rem]" />
      <div className="site-pad relative grid gap-x-12 gap-y-10 pt-16 pb-14 md:pt-24 lg:grid-cols-[minmax(0,1.1fr)_minmax(0,0.9fr)] lg:items-end lg:pb-20">
        <div className="flex flex-col items-start gap-6">
          <p className="site-eyebrow">Synthetic monitoring, on-call, status pages</p>
          <h1 id="hero" className="site-display">
            Monitoring your coding agent can operate.
          </h1>
          <p className="site-lede max-w-xl">
            ferricheck runs your checks in real browsers, on our runners or inside your network, pages whoever is on
            call and tells your customers. All of it is an MCP server, so the agent that ships your code also writes the
            check and works the incident.
          </p>
          <StartActions
            secondary={
              <Button size="lg" variant="outline" asChild>
                <Link to="/docs">Read the docs</Link>
              </Button>
            }
          />
        </div>
        <div className="flex min-w-0 flex-col gap-3">
          <SiteCode
            title="Terminal"
            language="shell"
            prompt
            wrap
            copyLabel="Copy the command"
            code={`claude mcp add --transport http ferricheck ${origin}/mcp`}
          />
          <SiteCode title="Then ask for a check" code={PROMPT} copyLabel="Copy the prompt" />
        </div>
      </div>
      <div className="site-pad relative">
        <Shot name="run" priority crop="narrow" className="rounded-b-none border-b-0 shadow-none" />
      </div>
    </Section>
  );
}

function Step({
  number,
  title,
  children,
  artefact,
  more,
}: {
  number: string;
  title: string;
  children: ReactNode;
  artefact: ReactNode;
  more: { path: string; label: string };
}) {
  return (
    <div className="grid border-t lg:grid-cols-[minmax(0,5fr)_minmax(0,7fr)]">
      <div className="site-pad flex flex-col items-start gap-4 py-10 lg:border-r lg:py-14">
        <span className="font-mono text-sm text-faint tabular-nums">{number}</span>
        <h3 className="site-h3 text-xl">{title}</h3>
        <p className="site-copy">{children}</p>
        <MoreLink path={more.path}>{more.label}</MoreLink>
      </div>
      <div className="site-pad flex min-w-0 items-center bg-sunken/60 pb-10 lg:py-14">
        <div className="w-full min-w-0">{artefact}</div>
      </div>
    </div>
  );
}

function Steps() {
  return (
    <Section labelledBy="steps">
      <SectionHeading
        id="steps"
        eyebrow="End to end"
        title="From a prompt to a paged engineer, without leaving the editor."
      >
        The agent does each step with the same tools you have in the web app and the CLI, inside the scopes you granted
        it when it signed in.
      </SectionHeading>
      <Step
        number="01"
        title="It writes the check"
        more={{ path: "/docs/get-started/with-an-agent", label: "Quickstart with an agent" }}
        artefact={<SiteCode title="checks/checkout.ts" language="typescript" code={CHECK_SCRIPT} />}
      >
        A browser check is a plain script against a Playwright-shaped API. The agent picks a location with{" "}
        <C>list_locations</C>, tries the script with <C>test_check</C> without saving anything, and saves it with{" "}
        <C>create_check</C>. Secrets are read by name and never pass through the agent.
      </Step>
      <Step
        number="02"
        title="It runs on a schedule, in a real browser"
        more={{ path: "/docs/monitor/browser-checks", label: "How a browser check runs" }}
        artefact={<Shot name="checks" crop sizes={CROPPED} />}
      >
        Chromium, Firefox, WebKit or Lightpanda, on a schedule, from our locations or from runners inside your network.
        Every browser call is a step with its timing. A failed run keeps its screenshot, trace, video and network log,
        and <C>diagnose_run</C> explains it.
      </Step>
      <Step
        number="03"
        title="It works the incident"
        more={{ path: "/docs/respond/incidents", label: "Incidents" }}
        artefact={<Shot name="incident" crop sizes={CROPPED} />}
      >
        A check that keeps failing opens an incident and pages by your escalation policy. From there a person or the
        agent acknowledges it, attaches the incidents that are one outage, publishes a status report and drafts the
        postmortem.
      </Step>
    </Section>
  );
}

type Facts = [name: string, what: string][];

const TEST_FACTS: Facts = [
  ["Suites", "JS/TS specs, 17-module BDD catalog"],
  ["Migrate", "ferricheck migrate playwright"],
  ["Workers", "spread across a location's runners"],
  ["Flaky & clusters", "flake rates, mutes, failure clusters"],
  ["Re-attempts", "rerun only what failed"],
  ["PR & MR", "GitHub Check Runs, GitLab MR notes"],
  ["Reports", "CTRF, SARIF, HTML, JUnit, JSON, blob"],
  ["Visual", "branch baselines, draw-to-mask, loupe"],
  ["Network", "a private location or a tunnel"],
];

const SESSION_FACTS: Facts = [
  ["CDP", "for Playwright-compatible clients"],
  ["MCP", "9 in-band session_* & ferridriver tools"],
  ["Live view", "Wayland & screencast, human takeover"],
  ["request_human", "the agent asks, a person answers"],
  ["Replay", "frames, console and network"],
  ["Sign-in", "sealed storage state or profiles"],
  ["Network", "through a tunnel or proxy"],
  ["Recorder", "live view or ferricheck record"],
  ["Browser", "Chromium, Firefox, WebKit, Lightpanda"],
];

function FactList({ facts }: { facts: Facts }) {
  return (
    <dl className="divide-y rounded-lg border bg-background">
      {facts.map(([name, what]) => (
        <div key={name} className="flex items-baseline justify-between gap-4 px-3.5 py-2">
          <dt className="shrink-0 font-mono type-meta text-foreground">{name}</dt>
          <dd className="min-w-0 text-right type-meta text-faint">{what}</dd>
        </div>
      ))}
    </dl>
  );
}

function Pillar({
  to,
  label,
  title,
  children,
  facts,
  className,
}: {
  to: ProductPath;
  label: string;
  title: string;
  children: ReactNode;
  facts: Facts;
  className?: string;
}) {
  const page = PRODUCT.find((entry) => entry.to === to)!;
  return (
    <article className={cn("site-pad flex min-w-0 flex-col gap-5 border-t py-10 lg:py-12", className)}>
      <p className="site-eyebrow">{label}</p>
      <h3 className="site-h3 text-xl">{title}</h3>
      <p className="site-copy flex-1">{children}</p>
      <FactList facts={facts} />
      <Link
        to={to}
        className="group inline-flex items-center gap-1.5 self-start text-sm font-medium underline decoration-border-strong underline-offset-4 hover:decoration-foreground"
      >
        {page.title}
        <ArrowRight className="size-3.5 text-faint transition-transform duration-(--duration-fast) group-hover:translate-x-0.5 group-hover:text-foreground" />
      </Link>
    </article>
  );
}

function Pillars() {
  return (
    <Section labelledBy="pillars">
      <SectionHeading
        id="pillars"
        eyebrow="Three products, one account"
        title="Monitor it, test it, and give your agents a browser."
      >
        Checks, suites and sessions run on the same runners and the same engine, so a journey you wrote once is a
        monitor, a test and something an agent can drive.
      </SectionHeading>
      <div className="grid lg:grid-cols-3">
        <Pillar
          to="/product/monitoring"
          label="Monitor"
          title="Fourteen kinds of check, four browser engines"
          facts={KINDS}
        >
          HTTP, multistep API, heartbeat, browser, performance, accessibility, audit, heap, MCP, LLM, WebMCP, TCP, DNS
          and SSL checks — with SLOs, change events, incidents, on-call and status pages built in.
        </Pillar>
        <Pillar
          to="/product/test-suites"
          label="Test"
          title="Your suite, on our workers"
          className="lg:border-l"
          facts={TEST_FACTS}
        >
          <C>ferricheck run</C> ships a Playwright-style or Cucumber suite to a location&rsquo;s workers and exits with
          its verdict. The engine runs TypeScript without Node.
        </Pillar>
        <Pillar
          to="/product/browser-sessions"
          label="Browsers for agents"
          title="A hosted browser, a person one click away"
          className="lg:border-l"
          facts={SESSION_FACTS}
        >
          A session is a Chromium, Firefox, WebKit or Lightpanda browser on a runner that an agent or CI job drives
          while your team watches. Built for your own and internal apps, QA agents and CI.
        </Pillar>
      </div>
    </Section>
  );
}

function Cell({
  title,
  children,
  artefact,
  more,
  className,
}: {
  title: string;
  children: ReactNode;
  artefact: ReactNode;
  more: ReactNode;
  className?: string;
}) {
  return (
    <article className={cn("site-pad flex min-w-0 flex-col gap-4 border-t py-10 lg:py-12", className)}>
      <h3 className="site-h3">{title}</h3>
      <p className="site-copy max-w-lg">{children}</p>
      <div className="min-w-0 flex-1 pt-2">{artefact}</div>
      <div>{more}</div>
    </article>
  );
}

function Differences({ origin }: { origin: string }) {
  return (
    <Section labelledBy="differences">
      <SectionHeading
        id="differences"
        eyebrow="What is different"
        title="Built to be driven by code, and to run where you need it."
      >
        Six things you can check against the docs before you sign up.
      </SectionHeading>
      <div className="grid lg:grid-cols-2">
        <Cell
          title="The whole product is an MCP server"
          more={<MoreLink path="/docs/mcp">Every MCP tool</MoreLink>}
          artefact={
            <ul className="flex flex-wrap gap-1.5">
              {TOOLS.map((tool) => (
                <li
                  key={tool}
                  className="rounded-md border bg-sunken px-2 py-1 font-mono type-label font-normal text-muted-foreground"
                >
                  {tool}
                </li>
              ))}
            </ul>
          }
        >
          Not a read-only integration. 129 MCP tools, 9 in-band browser session tools, 6 resources and 5 workflow
          prompts cover checks, SLOs, change events, incidents, on-call, status pages, suites and sessions — each gated
          by scopes you tick at sign-in. A change that deletes checks answers with a plan and waits for you.
        </Cell>
        <Cell
          title="One binary, no Node"
          className="lg:border-l"
          more={<MoreLink path="/docs/get-started/from-code">Quickstart from code</MoreLink>}
          artefact={
            <SiteCode
              title="Terminal"
              language="shell"
              prompt
              code={`curl -fsSL ${origin}/install.sh | sh\nferricheck login --url ${origin}\nferricheck run --location eu-west`}
            />
          }
        >
          <C>ferricheck</C> is the CLI, the runner and the tunnel agent in one file. Suites run on ferridriver, which
          runs TypeScript specs and Cucumber features natively, without a Node runtime.
        </Cell>
        <Cell
          title="Four browser engines, one check"
          more={<MoreLink path="/docs/monitor/browser-checks">Browser checks</MoreLink>}
          artefact={<SiteCode title="ferricheck.toml" language="toml" code={DECLARATION} />}
        >
          Name Chromium, Firefox, WebKit and Lightpanda on a check and each run reports a result per browser. Emulation
          the chosen engine cannot do is refused when you save, naming the field, instead of being skipped silently.
        </Cell>
        <Cell
          title="Tunnels to localhost and staging"
          className="lg:border-l"
          more={<MoreLink path="/docs/monitor/tunnels">Tunnels</MoreLink>}
          artefact={
            <SiteCode
              title="Inside your network"
              language="shell"
              prompt
              code={`FERRICHECK_TUNNEL_KEY=fct_... ferricheck tunnel --name office\nferricheck run --tunnel office`}
            />
          }
        >
          An agent inside your network connects out and opens only the connections its allowlist admits. Checks, suite
          runs and sessions reach a staging app or a laptop through it, with nothing opened inbound.
        </Cell>
        <Cell
          title="Run all of it yourself"
          more={
            <Link
              to="/self-hosting"
              className="inline-flex items-center gap-1.5 text-sm font-medium underline decoration-border-strong underline-offset-4 hover:decoration-foreground"
            >
              Self-hosting <ArrowRight className="size-3.5 text-faint" />
            </Link>
          }
          artefact={<SiteCode title="Terminal" language="shell" prompt code={COMPOSE} />}
        >
          Source-available under <C>FSL-1.1-ALv2</C> with public <C>ghcr.io</C> images, a one-command single-box
          installer, multi-replica Docker Compose and a Helm chart. Runs unrestricted with zero paywalls on Postgres and
          an S3-compatible bucket or local volume.
        </Cell>
        <Cell
          title="Evidence, not a red dot"
          className="lg:border-l"
          more={<MoreLink path="/docs/monitor/checks">Checks and runs</MoreLink>}
          artefact={
            <ul className="grid grid-cols-2 gap-px overflow-hidden rounded-lg border bg-border text-sm">
              {[
                ["Trace", "every step and its timing"],
                ["Video", "per attempt, by policy"],
                ["HAR", "the run's traffic, replayable"],
                ["Screenshots", "at the failure, and compared"],
                ["Replay", "a session's frames, console, network"],
                ["AI diagnosis", "what failed and why, on request"],
              ].map(([name, what]) => (
                <li key={name} className="flex flex-col gap-0.5 bg-background px-3.5 py-3">
                  <span className="font-medium">{name}</span>
                  <span className="type-meta text-faint">{what}</span>
                </li>
              ))}
            </ul>
          }
        >
          Each kept by a policy you set per check: always, on failure, on retry or never. Secrets and the cookies of a
          signed-in state are redacted from all of it before it leaves the runner.
        </Cell>
      </div>
    </Section>
  );
}

/** The close of every site page: one sentence, the two actions, the install line. */
export function Closing({ origin, title = "Start with one check." }: { origin: string; title?: string }) {
  return (
    <Section className="border-b-0" labelledBy="closing">
      <div className="site-pad grid items-center gap-10 py-16 md:py-24 lg:grid-cols-[minmax(0,1fr)_minmax(0,26rem)]">
        <div className="flex flex-col items-start gap-5">
          <h2 id="closing" className="site-title">
            {title}
          </h2>
          <p className="site-lede max-w-xl">
            Sign up, paste an address, and the first run arrives in seconds. Or hand the job to your agent.
          </p>
          <StartActions
            secondary={
              <Button size="lg" variant="outline" asChild>
                <DocsLink path="/docs/get-started/quickstart">Quickstart</DocsLink>
              </Button>
            }
          />
        </div>
        <SiteCode
          title="Or from a terminal"
          language="shell"
          prompt
          code={`curl -fsSL ${origin}/install.sh | sh\nferricheck login --url ${origin}\nferricheck init --project web --url https://example.com\nferricheck deploy`}
        />
      </div>
    </Section>
  );
}

export function Landing({ origin }: { origin: string }) {
  return (
    <>
      <Hydrated />
      <Hero origin={origin} />
      <Steps />
      <Pillars />
      <Differences origin={origin} />
      <Closing origin={origin} />
    </>
  );
}
