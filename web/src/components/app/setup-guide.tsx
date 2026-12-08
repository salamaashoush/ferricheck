import { Link } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { Check, ChevronDown, ChevronRight, ChevronUp } from "lucide-react";
import { useState } from "react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { checkChoicesQuery, keys, meQuery, orgQuery, projectLocationsQuery, runQuery, setupQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { DocsLink } from "#/components/app/docs-link";
import { setups, useConnectAgent } from "#/components/app/connect-agent";
import { InlineAlert } from "#/components/app/inline-alert";
import { PageHeader, Panel } from "#/components/app/page";
import { QuickStart } from "#/components/app/quick-start";
import { Elapsed } from "#/components/app/time";
import { Button } from "#/components/ui/button";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { useAction } from "#/hooks/use-action";
import { ms } from "#/lib/format";
import { useServerMeta } from "#/lib/meta";

type Step = Schemas["SetupStep"];

const TITLES: Record<Step, string> = {
  monitor: "Monitor something",
  watchItRun: "Watch it run",
  hearWhenItFails: "Hear when it fails",
  inviteYourTeam: "Invite your team",
  connectCiOrAnAgent: "Connect CI or an agent",
  giveAnAgentABrowser: "Give an agent a browser",
};

/** The address this install answers at, known once the page runs in the browser. */
function useOrigin() {
  return typeof window === "undefined" ? "https://ferricheck.example.com" : window.location.origin;
}

function Mark({ index, done, current }: { index: number; done: boolean; current: boolean }) {
  return (
    <span
      aria-hidden
      className={
        done
          ? "flex size-6 shrink-0 items-center justify-center rounded-full bg-ok-subtle text-ok-foreground"
          : `flex size-6 shrink-0 items-center justify-center rounded-full border type-label ${current ? "border-foreground text-foreground" : "text-faint"}`
      }
    >
      {done ? <Check className="size-3.5" /> : index}
    </span>
  );
}

const linkClass = "text-link underline-offset-4 hover:underline";

/** The first step's three ways in: an address, a file in a repository, or an agent. */
function MonitorSomething({ org, project }: { org: string; project: string }) {
  const origin = useOrigin();
  const claude = setups(origin)[0]!;
  const prompt = `Using the ferricheck MCP server, add an uptime check for https://example.com to project ${project} in ${org}. Run it once with test_check and save it with create_check when it passes.`;
  const connectAgent = useConnectAgent();
  return (
    <div className="flex flex-col gap-4">
      <Tabs defaultValue="address" className="gap-4">
        <TabsList variant="line" className="-mx-1 max-w-full overflow-x-auto">
          <TabsTrigger value="address">Paste an address</TabsTrigger>
          <TabsTrigger value="code">From code</TabsTrigger>
          <TabsTrigger value="agent">With an agent</TabsTrigger>
        </TabsList>
        <TabsContent value="address">
          <QuickStart org={org} project={project} />
        </TabsContent>
        <TabsContent value="code" className="flex flex-col gap-3">
          <p className="max-w-[72ch] type-prose text-muted-foreground">
            Install the CLI, sign it in to this organization, and write a check into a{" "}
            <code className="font-mono type-meta">ferricheck.toml</code> beside your code. Then run it once, and deploy
            it.
          </p>
          <CodeBlock language="shell" label="Copy the install command" code={`curl -fsSL ${origin}/install.sh | sh`} />
          <CodeBlock
            language="shell"
            label="Copy the commands"
            code={`ferricheck login --url ${origin}\nferricheck init --project ${project} --url https://example.com\nferricheck test\nferricheck deploy`}
          />
          <p className="type-meta text-muted-foreground">
            <DocsLink to="/docs/get-started/from-code">Quickstart from code</DocsLink> explains each step.
          </p>
        </TabsContent>
        <TabsContent value="agent" className="flex flex-col gap-3">
          <p className="max-w-[72ch] type-prose text-muted-foreground">{claude.intro}</p>
          {claude.steps.map((step) => (
            <CodeBlock key={step.code} language="shell" code={step.code} label="Copy the Claude Code setup" />
          ))}
          <p className="max-w-[72ch] type-prose text-muted-foreground">Then ask it for the check:</p>
          <CodeBlock code={prompt} wrap label="Copy the prompt" />
          <p className="type-meta text-muted-foreground">
            Cursor, VS Code or another client?{" "}
            <button type="button" className={linkClass} onClick={connectAgent}>
              Connect an agent…
            </button>
          </p>
        </TabsContent>
      </Tabs>
      <p className="type-meta text-muted-foreground">
        Or build one:{" "}
        <Link to="/$org/$project/checks/new" params={{ org, project }} className={linkClass}>
          New check
        </Link>
        {" · "}
        <Link
          to="/$org/$project/sessions"
          params={{ org, project }}
          search={{ create: true, preset: "recording" }}
          className={linkClass}
        >
          Record a journey
        </Link>
        {" · "}
        <Link to="/$org/$project/agent-runs" params={{ org, project }} search={{ create: true }} className={linkClass}>
          Write a check with AI
        </Link>
      </p>
    </div>
  );
}

/**
 * A first run as it arrives over the event stream: of the oldest check that
 * has not passed yet. Quick start makes the uptime check before its hourly
 * Web Vitals companion, so the fast one is followed first.
 */
function WatchItRun({ org, project }: { org: string; project: string }) {
  // A project being set up holds a few checks; the first page has them.
  const { data: checks } = useSuspenseQuery(checkChoicesQuery(org, project, [], ""));
  const { data: locations } = useSuspenseQuery(projectLocationsQuery(org, project));
  const oldest = [...checks.items].sort((a, b) => a.createdAt.localeCompare(b.createdAt));
  const followed = oldest.find((check) => check.states[0]?.status !== "passed") ?? oldest[0];
  const state = followed?.states[0];
  const run = useQuery({
    ...runQuery(org, project, state?.lastRunId ?? ""),
    enabled: Boolean(state),
  });
  if (!followed) return <p className="type-prose text-faint">Waiting for step 1.</p>;
  const check = (
    <Link
      to="/$org/$project/checks/$checkId"
      params={{ org, project, checkId: followed.id }}
      className="text-link hover:underline"
    >
      {followed.name}
    </Link>
  );
  const locationId = state?.locationId ?? followed.locations[0];
  const location = locations.find((l) => l.id === locationId);
  const where = location ? ` from ${location.name}` : "";
  const open = state && (
    <Link
      to="/$org/$project/runs/$runId"
      params={{ org, project, runId: state.lastRunId }}
      className="font-medium text-link hover:underline"
    >
      Open run
    </Link>
  );
  if (!state) {
    if (location && location.status !== "online")
      return (
        <InlineAlert
          tone="warn"
          title={`No runner is online at ${location.name}`}
          action={
            <Link
              to="/$org/$project/locations"
              params={{ org, project }}
              className="font-medium text-link hover:underline"
            >
              Locations
            </Link>
          }
        >
          {check} runs once one is.
        </InlineAlert>
      );
    return (
      <InlineAlert tone="info" title={`Waiting for the first run${where}`}>
        {check}, <Elapsed from={followed.createdAt} /> so far.
      </InlineAlert>
    );
  }
  if (state.status === "passed")
    return (
      <InlineAlert tone="ok" title={`Passed in ${ms(state.lastDurationMs)}${where}`} action={open}>
        {check} runs again every {Math.round(followed.intervalSeconds / 60)} minutes.
      </InlineAlert>
    );
  return (
    <InlineAlert
      tone={state.status === "degraded" ? "warn" : "bad"}
      title={`${state.status === "degraded" ? "Degraded" : "Failed"}${where}`}
      action={
        <>
          {open}
          <Link
            to="/$org/$project/checks/$checkId/edit"
            params={{ org, project, checkId: followed.id }}
            className="font-medium text-link hover:underline"
          >
            Edit check
          </Link>
        </>
      }
    >
      {check}
      {run.data?.error ? `: ${run.data.error}` : ""}
    </InlineAlert>
  );
}

function HearWhenItFails({ org }: { org: string }) {
  const { data: me } = useSuspenseQuery(meQuery);
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const meta = useServerMeta();
  return (
    <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3">
      <p className="max-w-[72ch] type-prose text-muted-foreground">
        {meta.email === false ? (
          "Email delivery is disabled on this server — route incidents to Slack, Teams, PagerDuty, or a webhook so they reach your team."
        ) : (
          <>
            Until you route them elsewhere, incidents email {organization.name}
            &rsquo;s owners and admins, you ({me.user.email}) among them. Send them to Slack, Teams, PagerDuty, or a
            webhook instead.
          </>
        )}
      </p>
      <Button variant="outline" size="sm" asChild>
        <Link to="/$org/alerts/channels" params={{ org }} search={{ create: true }}>
          Add a channel…
        </Link>
      </Button>
    </div>
  );
}

function InviteYourTeam({ org, project }: { org: string; project: string }) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3">
      <p className="max-w-[72ch] type-prose text-muted-foreground">
        Invite the people who own this project; they join it with the role you pick.
      </p>
      <Button variant="outline" size="sm" asChild>
        <Link to="/$org/settings/members" params={{ org }} search={{ create: true, project }}>
          Invite member…
        </Link>
      </Button>
    </div>
  );
}

function ConnectCiOrAnAgent({ org, project }: { org: string; project: string }) {
  return (
    <div className="flex flex-wrap items-center justify-between gap-x-6 gap-y-3">
      <p className="max-w-[72ch] type-prose text-muted-foreground">
        Run your test suite from CI on this project&rsquo;s runners.{" "}
        <DocsLink to="/docs/get-started/from-code">Or deploy checks from code</DocsLink>.
      </p>
      <Button variant="outline" size="sm" asChild className="shrink-0">
        <Link to="/$org/$project/suites/setup" params={{ org, project }}>
          Set up CI
        </Link>
      </Button>
    </div>
  );
}

function GiveAnAgentABrowser({ org, project }: { org: string; project: string }) {
  const connectAgent = useConnectAgent();
  const origin = useOrigin();
  const claude = setups(origin)[0]!;
  const prompt = `Using the ferricheck MCP server, open a browser session in project ${project} of ${org} with create_session, go to https://example.com and tell me what the page says. End it with end_session when you are done.`;
  return (
    <div className="flex flex-col gap-3">
      <p className="max-w-[72ch] type-prose text-muted-foreground">
        An agent opens a browser on your runners, drives it, and you watch or take over from Sessions. {claude.intro}
      </p>
      {claude.steps.map((step) => (
        <CodeBlock key={step.code} language="shell" code={step.code} label="Copy the Claude Code setup" />
      ))}
      <p className="max-w-[72ch] type-prose text-muted-foreground">Then ask it for a session:</p>
      <CodeBlock code={prompt} wrap label="Copy the session prompt" />
      <p className="type-meta text-muted-foreground">
        Cursor, VS Code or another client?{" "}
        <button type="button" className={linkClass} onClick={connectAgent}>
          Connect an agent…
        </button>
      </p>
    </div>
  );
}

function StepBody({ step, org, project }: { step: Step; org: string; project: string }) {
  switch (step) {
    case "monitor":
      return <MonitorSomething org={org} project={project} />;
    case "watchItRun":
      return <WatchItRun org={org} project={project} />;
    case "hearWhenItFails":
      return <HearWhenItFails org={org} />;
    case "inviteYourTeam":
      return <InviteYourTeam org={org} project={project} />;
    case "connectCiOrAnAgent":
      return <ConnectCiOrAnAgent org={org} project={project} />;
    case "giveAnAgentABrowser":
      return <GiveAnAgentABrowser org={org} project={project} />;
  }
}

function useDismiss(org: string, project: string) {
  return useAction(
    () =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/projects/{project}/setup/dismissal", {
          params: { path: { org, project } },
        }),
      ),
    {
      success: "Setup guide hidden. Reopen it from Find.",
      invalidates: [[...keys.org(org), "setup"]],
    },
  );
}

/** Whether a project's guide shows for the caller: steps left they may act on, and not hidden by them. */
export function useSetupGuide(org: string, project: string) {
  const { data } = useSuspenseQuery(setupQuery(org, project));
  const left = data.steps.filter((item) => !item.done).length;
  return { setup: data, left, open: left > 0 && !data.dismissedAt };
}

function stepsLeft(left: number) {
  return `${left} ${left === 1 ? "step" : "steps"} left`;
}

function Steps({
  items,
  org,
  project,
  current,
}: {
  items: Schemas["SetupItem"][];
  org: string;
  project: string;
  current?: Step;
}) {
  const [picked, setPicked] = useState<Step | null | undefined>(undefined);
  const active =
    picked === null ? undefined : picked && items.some((item) => item.step === picked && !item.done) ? picked : current;
  return (
    <ol>
      {items.map((item, index) => {
        const isOpen = !item.done && item.step === active;
        return (
          <li
            key={item.step}
            className="flex gap-4 border-b px-5 py-4 last:border-b-0"
            aria-current={item.step === current ? "step" : undefined}
          >
            <Mark index={index + 1} done={item.done} current={item.step === current} />
            <div className="flex min-w-0 flex-1 flex-col gap-3">
              {item.done ? (
                <h3 className="type-subheading text-muted-foreground">
                  {TITLES[item.step]}
                  <span className="sr-only"> (done)</span>
                </h3>
              ) : (
                <button
                  type="button"
                  aria-expanded={isOpen}
                  onClick={() => setPicked(isOpen ? null : item.step)}
                  className="flex w-full items-center justify-between gap-2 text-left type-subheading hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none rounded-sm"
                >
                  <span>{TITLES[item.step]}</span>
                  {isOpen ? (
                    <ChevronDown className="size-4 shrink-0 text-faint" aria-hidden />
                  ) : (
                    <ChevronRight className="size-4 shrink-0 text-faint" aria-hidden />
                  )}
                </button>
              )}
              {isOpen && <StepBody step={item.step} org={org} project={project} />}
            </div>
          </li>
        );
      })}
    </ol>
  );
}

/**
 * An empty project's overview: every step the caller may act on, the
 * current one open. Nothing is stored but a dismissal; each step is done
 * because the thing exists, whoever made it.
 */
export function SetupGuidePage({ org, project }: { org: string; project: Schemas["Project"] }) {
  const { setup, left } = useSetupGuide(org, project.slug);
  const dismiss = useDismiss(org, project.slug);
  const current = setup.steps.find((item) => !item.done)?.step;
  return (
    <>
      <PageHeader
        title="Overview"
        meta={[stepsLeft(left)]}
        description={`Set up ${project.name}: monitor something, watch it run, then bring your team and your pipeline.`}
        actions={
          <Button
            variant="ghost"
            aria-label="Dismiss the setup guide"
            onClick={() => dismiss.mutate(undefined)}
            disabled={dismiss.isPending}
          >
            Dismiss
          </Button>
        }
      />
      <Panel className="p-0">
        <Steps items={setup.steps} org={org} project={project.slug} current={current} />
      </Panel>
    </>
  );
}

/** A project with checks and steps left: a compact collapsible setup card below operational data. */
export function SetupGuideSection({ org, project }: { org: string; project: Schemas["Project"] }) {
  const { setup, left, open } = useSetupGuide(org, project.slug);
  const dismiss = useDismiss(org, project.slug);
  const [expanded, setExpanded] = useState(false);
  if (!open) return null;
  const total = setup.steps.length;
  const doneCount = total - left;
  const remaining = setup.steps.filter((item) => !item.done);
  const pct = total > 0 ? Math.round((doneCount / total) * 100) : 0;
  return (
    <section aria-label={`Set up ${project.name}`} className="mt-10">
      <Panel className="overflow-hidden p-0">
        <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 px-4 py-3">
          <div className="flex min-w-0 flex-wrap items-center gap-3">
            <h2 className="type-subheading">
              Set up {project.name}
              <span className="ml-2 font-normal type-meta text-muted-foreground tabular-nums">
                · {doneCount} of {total} complete
              </span>
            </h2>
            <div
              role="progressbar"
              aria-label="Setup progress"
              aria-valuenow={doneCount}
              aria-valuemin={0}
              aria-valuemax={total}
              className="h-1.5 w-24 shrink-0 overflow-hidden rounded-full bg-muted"
            >
              <div className="h-full rounded-full bg-ok transition-[width]" style={{ width: `${pct}%` }} />
            </div>
          </div>
          <div className="flex items-center gap-2">
            <Button
              type="button"
              variant="outline"
              size="sm"
              aria-expanded={expanded}
              onClick={() => setExpanded((value) => !value)}
            >
              {expanded ? (
                <>
                  Hide <ChevronUp />
                </>
              ) : (
                <>
                  Show steps <ChevronDown />
                </>
              )}
            </Button>
            <Button
              type="button"
              variant="ghost"
              size="sm"
              aria-label="Dismiss the setup guide"
              onClick={() => dismiss.mutate(undefined)}
              disabled={dismiss.isPending}
            >
              Dismiss
            </Button>
          </div>
        </div>
        {expanded && (
          <div className="border-t">
            <Steps items={remaining} org={org} project={project.slug} current={remaining[0]?.step} />
          </div>
        )}
      </Panel>
    </section>
  );
}
