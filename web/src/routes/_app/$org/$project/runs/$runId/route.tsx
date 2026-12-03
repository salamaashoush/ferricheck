import { Link, Outlet, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect } from "react";
import type { ReactNode } from "react";
import {
  ArrowRight,
  ArrowUpRight,
  ChevronLeft,
  ChevronRight,
  MoreHorizontal,
  Sparkles,
  Wrench,
  Zap,
} from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import { keys, locationNamesQuery, runContextQuery, runQuery, runTrafficQuery } from "#/api/queries";
import { DetailTabs } from "#/components/app/detail-tabs";
import type { DetailTab } from "#/components/app/detail-tabs";
import { InlineAlert } from "#/components/app/inline-alert";
import { KeyValue } from "#/components/app/key-value";
import { DetailLayout, DetailMain, DetailRail, Page, PageHeader, Panel, Section } from "#/components/app/page";
import { requestFailed } from "#/components/app/run/browser";
import { Artifacts, LocationResult, RecentRuns, Redacted, Verdict, size } from "#/components/app/run/common";
import { TlsDetails } from "#/components/app/run/http";
import { attemptsLine, streakLine } from "#/components/app/run/story";
import type { Run, RunContext } from "#/components/app/run/types";
import { ShareButton } from "#/components/app/share-dialog";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge, StatusDot, TEXT, outcomeStatus, statusLabel, toneOf } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Progress } from "#/components/ui/progress";
import { Spinner } from "#/components/ui/spinner";
import { Tabs, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { clock, ms, when } from "#/lib/format";
import { useRunPage } from "./-shared";
import { inProject } from "#/lib/moved";
import { PART_LABEL, runParts } from "./-tabs";
import { runStatus } from "#/lib/runs";

export const Route = createFileRoute("/_app/$org/$project/runs/$runId")({
  validateSearch: z.object({
    step: z.string().optional(),
    t: z.number().optional(),
  }),
  loader: async ({ context, params, location }) => {
    const [run] = await Promise.all([
      inProject(context, location, params, { kind: "run", id: params.runId }, () =>
        context.queryClient.ensureQueryData(runQuery(params.org, params.project, params.runId)),
      ),
      context.queryClient.ensureQueryData(locationNamesQuery(params.org)),
      context.queryClient.ensureQueryData(runContextQuery(params.org, params.project, params.runId)),
    ]);
    return { crumb: run.checkName };
  },
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: RunDetail,
});

/** The step and moment a link lands on belong to the whole run, so every tab keeps them. */
const SHARED = ["step", "t"] as const;

const CATEGORY: Record<string, { label: string; tone: Tone }> = {
  app_regression: { label: "Users are affected", tone: "bad" },
  check_drift: { label: "The check is out of date", tone: "warn" },
  network: { label: "Network between runner and site", tone: "warn" },
  flaky: { label: "Timing-dependent", tone: "neutral" },
  unknown: { label: "Unclear", tone: "neutral" },
};

function RunDetail() {
  const { org, project, runId } = Route.useParams();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const can = useRights(org);
  const page = useRunPage(org, project, runId);
  const { run, context, location, locationName, shown, failed, files, now } = page;
  const detail = run.detail;
  const params = { org, runId };

  const diagnose = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/runs/{id}/diagnose", {
          params: { path: { org, project, id: runId } },
        }),
      ),
    {
      onSuccess: () => void queryClient.invalidateQueries({ queryKey: runQuery(org, project, runId).queryKey }),
      invalidates: [keys.incidents(org)],
    },
  );
  const runAgain = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/checks/{id}/run", {
          params: { path: { org, project, id: run.checkId } },
          body: {},
        }),
      ),
    {
      success: (queued) => `Queued ${queued.jobs.length} run${queued.jobs.length === 1 ? "" : "s"}`,
      invalidates: [keys.check(org, run.checkId)],
    },
  );

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.metaKey || event.ctrlKey || event.altKey) return;
      const target = event.target as HTMLElement | null;
      if (target?.closest("input, textarea, select, [contenteditable]")) return;
      if (event.key === "[" && context.previous) {
        event.preventDefault();
        void navigate({ to: "/$org/$project/runs/$runId", params: { org, project, runId: context.previous } });
      } else if (event.key === "]" && context.next) {
        event.preventDefault();
        void navigate({ to: "/$org/$project/runs/$runId", params: { org, project, runId: context.next } });
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [context.next, context.previous, navigate, org, project]);

  const trigger = [
    run.trigger.charAt(0).toUpperCase() + run.trigger.slice(1),
    run.attempt > 0 && `attempt ${run.attempt + 1}`,
    run.inMaintenance && "during maintenance",
    run.flaky && "flaky: passed only after a failed attempt",
  ]
    .filter(Boolean)
    .join(", ");
  const parts = runParts(run, context);

  const failedNetworkCount = (page.network?.entries ?? []).filter(requestFailed).length;
  const consoleErrorCount =
    page.consoleLines.filter((entry) => entry.level === "error").length + (detail.pageErrors ?? []).length;
  const hasFailureChanges = failed && Boolean(context.diff && context.lastPass) && page.changes.length > 0;

  const changesTab: DetailTab = {
    label: "Changes",
    to: "/$org/$project/runs/$runId/changes",
    params,
    count: page.changes.length,
    tone: page.changes.length > 0 ? "warn" : undefined,
    hidden: page.changes.length === 0,
  };

  const tabs: DetailTab[] = [
    { label: parts[0] === "steps" ? "Steps" : "Result", to: "/$org/$project/runs/$runId", params },
    ...(hasFailureChanges ? [changesTab] : []),
    ...parts.slice(1).map((part) => ({
      label: PART_LABEL[part],
      to: "/$org/$project/runs/$runId/$part" as const,
      params: { ...params, part },
    })),
    {
      label: "Recording",
      to: "/$org/$project/runs/$runId/recording",
      params,
      hidden: page.videos.length === 0,
    },
    {
      label: "Tests",
      to: "/$org/$project/runs/$runId/tests",
      params,
      count: page.tests?.length,
      hidden: (page.tests?.length ?? 0) === 0,
    },
    {
      label: "Network",
      to: "/$org/$project/runs/$runId/network",
      params,
      count: page.network?.entries?.length,
      tone: failedNetworkCount > 0 ? "bad" : undefined,
      hidden: (page.network?.entries?.length ?? 0) === 0,
    },
    {
      label: "Console",
      to: "/$org/$project/runs/$runId/console",
      params,
      count: page.consoleCount,
      tone: consoleErrorCount > 0 ? "bad" : undefined,
      hidden: !page.browser,
    },
    ...(!hasFailureChanges ? [changesTab] : []),
    {
      label: "Values",
      to: "/$org/$project/runs/$runId/values",
      params,
      count: run.values?.values.length,
      hidden: !run.values?.values.length,
    },
    { label: "Trace", to: "/$org/$project/runs/$runId/trace", params, hidden: !page.trace },
    { label: "Output", to: "/$org/$project/runs/$runId/output", params, hidden: !detail.log },
  ];

  return (
    <Page>
      <PageHeader
        lead={<StatusDot status={shown} className="size-2.5" />}
        title={run.checkName}
        meta={[
          <StatusBadge key="status" status={shown} />,
          <Timestamp key="at" iso={run.startedAt} absolute />,
          location,
          ms(run.durationMs),
          trigger,
        ]}
        actions={
          <>
            {failed && !run.diagnosis && (
              <Button onClick={() => diagnose.mutate(undefined)} disabled={diagnose.isPending}>
                {diagnose.isPending ? <Spinner /> : <Sparkles />}
                Explain this failure
              </Button>
            )}
            {run.checkKind !== "heartbeat" && can.project(project, "checks.run") && (
              <Button variant="outline" onClick={() => runAgain.mutate(undefined)} disabled={runAgain.isPending}>
                {runAgain.isPending ? <Spinner /> : <Zap />}
                Run again
              </Button>
            )}
            <ShareButton org={org} project={project} kind="run" objectId={runId} />
            <Button variant="outline" asChild>
              <Link to="/$org/$project/checks/$checkId" params={{ org, project, checkId: run.checkId }}>
                View check <ArrowUpRight />
              </Link>
            </Button>
            {/* Beside the buttons where they fit; one menu on a phone, so the actions keep one row. */}
            <div className="hidden sm:flex">
              <NavButton org={org} id={context.previous} label={`Previous run at ${location} ([)`}>
                <ChevronLeft />
              </NavButton>
              <NavButton org={org} id={context.next} label={`Next run at ${location} (])`}>
                <ChevronRight />
              </NavButton>
            </div>
            <NavMenu org={org} previous={context.previous} next={context.next} location={location} />
          </>
        }
      />

      <DetailLayout>
        <DetailMain>
          <div className="flex flex-col gap-6">
            <RunVerdict org={org} run={run} context={context} location={location} locationName={locationName} />
            {hasFailureChanges && context.lastPass && (
              <InlineAlert
                tone="warn"
                title={`What changed since last pass (${page.changes.length} ${page.changes.length === 1 ? "difference" : "differences"})`}
                action={
                  <div className="flex flex-wrap items-center gap-4">
                    <Link
                      to="/$org/$project/runs/$runId/changes"
                      params={{ org, project, runId }}
                      className="inline-flex items-center gap-1 font-medium text-link hover:underline"
                    >
                      Inspect changes <ArrowRight className="size-3.5" />
                    </Link>
                    <Link
                      to="/$org/$project/runs/$runId"
                      params={{ org, project, runId: context.lastPass.id }}
                      className="inline-flex items-center gap-1 text-muted-foreground hover:text-foreground hover:underline"
                    >
                      Open last pass ({when(context.lastPass.startedAt)}) <ArrowUpRight className="size-3.5" />
                    </Link>
                  </div>
                }
              >
                Compare what shifted between this failure and the last passing run at {location}.
              </InlineAlert>
            )}
            {context.attempts.length > 1 && <Attempts org={org} run={run} attempts={context.attempts} />}
          </div>

          {run.diagnosis && <Diagnosis org={org} run={run} />}

          <DetailTabs label="Run" shared={SHARED} tabs={tabs}>
            <Outlet />
          </DetailTabs>
        </DetailMain>

        <DetailRail>
          {context.siblings.length > 0 && (
            <Section id="elsewhere" title="Same time elsewhere">
              <Panel className="flex flex-col gap-2 p-4">
                <LocationResult name={location} status={shown} durationMs={run.durationMs} />
                {context.siblings.map((sibling) => (
                  <Link
                    key={sibling.id}
                    to="/$org/$project/runs/$runId"
                    params={{ org, project, runId: sibling.id }}
                    className="rounded-sm hover:underline focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                  >
                    <LocationResult
                      name={locationName(sibling.locationId)}
                      status={runStatus(sibling)}
                      durationMs={sibling.durationMs}
                    />
                  </Link>
                ))}
              </Panel>
            </Section>
          )}
          {context.recent.length > 1 && (
            <Section id="recent" title={`Recent runs at ${location}`}>
              <Panel className="p-4">
                <RecentRuns org={org} project={project} runs={context.recent} current={runId} />
              </Panel>
            </Section>
          )}
          {run.tunnel && <RunTunnel org={org} run={run} tunnel={run.tunnel} />}
          {detail.exchange?.tls && (
            <Section id="tls" title="Certificate">
              <TlsDetails tls={detail.exchange.tls} now={now} />
            </Section>
          )}
          {files.length > 0 && (
            <Section id="artifacts" title="Artifacts" description={detail.captureNote ?? undefined}>
              <Artifacts now={now} items={files} />
            </Section>
          )}
          <Section id="details" title="Details">
            <Panel className="p-4">
              <KeyValue
                items={[
                  { label: "Started", value: <Timestamp iso={run.startedAt} absolute /> },
                  { label: "Location", value: location },
                  ...(run.values?.environment
                    ? [
                        {
                          label: "Environment",
                          value: <span className="font-mono type-meta">{run.values.environment}</span>,
                        },
                      ]
                    : []),
                  { label: "Duration", value: <span className="tabular-nums">{ms(run.durationMs)}</span> },
                  { label: "Trigger", value: trigger },
                  ...(run.checkVersion != null
                    ? [
                        {
                          label: "Check version",
                          value:
                            run.checkVersion === context.checkVersion
                              ? String(run.checkVersion)
                              : `${run.checkVersion}, now ${context.checkVersion}`,
                        },
                      ]
                    : []),
                  ...provenanceItems(run),
                  { label: "Run ID", value: <span className="font-mono type-meta break-all">{run.id}</span> },
                ]}
              />
            </Panel>
          </Section>
        </DetailRail>
      </DetailLayout>
    </Page>
  );
}

const BROWSERS: Record<string, string> = {
  chromium: "Chromium",
  firefox: "Firefox",
  webkit: "WebKit",
  lightpanda: "Lightpanda",
};

/** What ran the run, and the trace its requests carried. */
function provenanceItems(run: Run): { label: string; value: ReactNode }[] {
  const { provenance, trace } = run;
  const items: { label: string; value: ReactNode }[] = [];
  if (provenance.runnerName) {
    items.push({
      label: "Runner",
      value: provenance.runnerVersion
        ? `${provenance.runnerName}, v${provenance.runnerVersion}`
        : provenance.runnerName,
    });
  }
  if (provenance.browserName) {
    const name = BROWSERS[provenance.browserName] ?? provenance.browserName;
    items.push({ label: "Browser", value: [name, provenance.browserVersion].filter(Boolean).join(" ") });
  }
  if (provenance.ferridriverVersion) {
    items.push({
      label: "ferridriver",
      value: <span className="font-mono type-meta break-all">{provenance.ferridriverVersion}</span>,
    });
  }
  if (trace) {
    const id = <span className="font-mono type-meta break-all">{trace.traceId}</span>;
    items.push({
      label: "Trace",
      value: trace.url ? (
        <a href={trace.url} target="_blank" rel="noreferrer" className="text-link hover:underline">
          {id}
        </a>
      ) : (
        id
      ),
    });
  }
  return items;
}

function NavButton({
  org,
  id,
  label,
  children,
}: {
  org: string;
  id: string | null | undefined;
  label: string;
  children: ReactNode;
}) {
  const { project } = Route.useParams();
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        {id ? (
          <Button variant="ghost" size="icon" aria-label={label} asChild>
            <Link to="/$org/$project/runs/$runId" params={{ org, project, runId: id }}>
              {children}
            </Link>
          </Button>
        ) : (
          <Button variant="ghost" size="icon" aria-label={label} disabled>
            {children}
          </Button>
        )}
      </TooltipTrigger>
      <TooltipContent>{id ? label : `No ${label.toLowerCase()}`}</TooltipContent>
    </Tooltip>
  );
}

function NavMenu({
  org,
  previous,
  next,
  location,
}: {
  org: string;
  previous: string | null | undefined;
  next: string | null | undefined;
  location: string;
}) {
  const { project } = Route.useParams();
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="outline" size="icon" aria-label={`Other runs at ${location}`} className="sm:hidden">
          <MoreHorizontal />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end">
        <DropdownMenuItem disabled={!previous} asChild={Boolean(previous)}>
          {previous ? (
            <Link to="/$org/$project/runs/$runId" params={{ org, project, runId: previous }}>
              <ChevronLeft /> Previous run at {location}
            </Link>
          ) : (
            <>
              <ChevronLeft /> No previous run at {location}
            </>
          )}
        </DropdownMenuItem>
        <DropdownMenuItem disabled={!next} asChild={Boolean(next)}>
          {next ? (
            <Link to="/$org/$project/runs/$runId" params={{ org, project, runId: next }}>
              <ChevronRight /> Next run at {location}
            </Link>
          ) : (
            <>
              <ChevronRight /> No next run at {location}
            </>
          )}
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function RunVerdict({
  org,
  run,
  context,
  location,
  locationName,
}: {
  org: string;
  run: Run;
  context: RunContext;
  location: string;
  locationName: (id: string | null | undefined) => string;
}) {
  const verdict = run.detail.verdict;
  const tone = toneOf(runStatus(run));
  const footer =
    context.siblings.length > 0 ? (
      <>
        <LocationResult name={location} status={runStatus(run)} />
        {context.siblings.map((sibling) => (
          <LocationResult key={sibling.id} name={locationName(sibling.locationId)} status={runStatus(sibling)} />
        ))}
      </>
    ) : undefined;
  if (tone === "ok") {
    return <Verdict tone="ok" title={`Passed in ${ms(run.durationMs)}.`} footer={footer} />;
  }
  const lines: ReactNode[] = [];
  if (verdict?.observed) lines.push(<>The page showed the heading “{verdict.observed}” instead.</>);
  if (run.detail.heartbeat) {
    const beat = run.detail.heartbeat;
    lines.push(
      <>
        Expected a ping every {ms(beat.periodSeconds * 1000)}
        {beat.graceSeconds > 0 && ` with ${ms(beat.graceSeconds * 1000)} of grace`}, so it was overdue at{" "}
        {clock(beat.overdueSince)}.
      </>,
    );
  }
  const tunnelOffline = run.errorCause === "tunnel_offline" ? run.tunnel : undefined;
  if (tunnelOffline) {
    lines.push(
      <>
        The check goes through the tunnel <TunnelName org={org} project={run.projectSlug} tunnel={tunnelOffline} />, and
        no agent of it was connected, so this run says nothing about the target. It does not count against the check: no
        incident, no change to uptime. The tunnel&apos;s offline alert tells whoever runs its agent.
      </>,
    );
  } else if (runStatus(run) === "not_judged") {
    lines.push(
      <>
        ferricheck could not run the check here, so this run says nothing about the target. It does not count against
        the check: no incident, no change to uptime. It was retried from another location if one was online.
      </>,
    );
  } else {
    lines.push(streakLine(context, location));
  }
  return (
    <Verdict
      tone={tone}
      title={
        tunnelOffline ? (
          `Not judged: the tunnel ${tunnelOffline.name} had no agent`
        ) : (
          <ErrorTitle
            text={verdict?.summary ?? run.error ?? (tone === "warn" ? "Slower than the degraded limit." : "Failed.")}
          />
        )
      }
      lines={lines}
      footer={footer}
    />
  );
}

function TunnelName({ org, project, tunnel }: { org: string; project: string; tunnel: NonNullable<Run["tunnel"]> }) {
  if (!tunnel.id) return <span className="font-mono type-meta">{tunnel.name}</span>;
  return (
    <Link
      to="/$org/$project/tunnels/$tunnelId"
      params={{ org, project, tunnelId: tunnel.id }}
      className="font-mono type-meta text-link hover:underline"
    >
      {tunnel.name}
    </Link>
  );
}

/** What the run sent through its tunnel, one line per target and outcome. */
function RunTunnel({ org, run, tunnel }: { org: string; run: Run; tunnel: NonNullable<Run["tunnel"]> }) {
  const traffic = useQuery(runTrafficQuery(org, run.projectSlug, run.id));
  const items = traffic.data?.items ?? [];
  return (
    <Section id="tunnel" title="Tunnel">
      <Panel className="flex flex-col gap-3 p-4">
        <p>
          Its connections went through <TunnelName org={org} project={run.projectSlug} tunnel={tunnel} />
          {tunnel.ephemeral ? ", opened for one run." : "."}
        </p>
        {traffic.isPending ? (
          <p className="text-muted-foreground">Loading traffic…</p>
        ) : items.length === 0 ? (
          <p className="text-muted-foreground">It sent nothing through the tunnel.</p>
        ) : (
          <ul aria-label="Tunnel traffic" className="flex flex-col gap-2">
            {items.map((stream) => (
              <li key={stream.id} className="flex flex-col gap-0.5">
                <span className="flex items-center justify-between gap-3">
                  <span className="truncate font-mono type-meta">{`${stream.host}:${stream.port}`}</span>
                  <StatusBadge status={outcomeStatus(stream.outcome)} className="shrink-0" />
                </span>
                <span className="type-meta text-muted-foreground tabular-nums">
                  {stream.streams === 1 ? "1 connection" : `${stream.streams} connections`}
                  {stream.outcome === "ok" && `, ${size(stream.bytesUp)} up, ${size(stream.bytesDown)} down`}
                </span>
                {stream.error && <span className="type-meta break-words text-bad-foreground">{stream.error}</span>}
              </li>
            ))}
          </ul>
        )}
      </Panel>
    </Section>
  );
}

function ErrorTitle({ text }: { text: string }) {
  return (
    <span className="break-words">
      <Redacted text={text.split("\n")[0] ?? text} />
    </span>
  );
}

function Attempts({ org, run, attempts }: { org: string; run: Run; attempts: RunContext["attempts"] }) {
  const line = attemptsLine(attempts);
  return (
    <div className="flex flex-col gap-1">
      <Tabs value={run.id}>
        <TabsList variant="line" className="border-b pb-0">
          {attempts.map((attempt, i) => (
            <TabsTrigger key={attempt.id} value={attempt.id} asChild>
              <Link to="/$org/$project/runs/$runId" params={{ org, project: run.projectSlug, runId: attempt.id }}>
                Attempt {i + 1}{" "}
                <span className={TEXT[toneOf(runStatus(attempt))]}>{statusLabel(runStatus(attempt))}</span>
                <span className="text-faint tabular-nums">{ms(attempt.durationMs)}</span>
              </Link>
            </TabsTrigger>
          ))}
        </TabsList>
      </Tabs>
      {line && <p className="text-muted-foreground">{line}</p>}
    </div>
  );
}

function Diagnosis({ org, run }: { org: string; run: Run }) {
  const diagnosis = run.diagnosis!;
  return (
    <Section
      id="diagnosis"
      title={
        <span className="inline-flex items-center gap-2">
          <Sparkles className="size-4 text-muted-foreground" /> Diagnosis
        </span>
      }
    >
      <Panel className="flex flex-col gap-3 p-4">
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <span className={`font-medium ${TEXT[CATEGORY[diagnosis.category]?.tone ?? "neutral"]}`}>
            {CATEGORY[diagnosis.category]?.label ?? diagnosis.category}
          </span>
          <span className="text-muted-foreground tabular-nums">
            {Math.round(diagnosis.confidence * 100)}% confident
          </span>
          <Progress value={diagnosis.confidence * 100} className="h-1 w-24" aria-label="Confidence" />
        </div>
        <p className="type-prose">{diagnosis.summary}</p>
        {diagnosis.repairedScript && (
          <Button variant="outline" size="sm" asChild className="w-fit">
            <Link
              to="/$org/$project/checks/$checkId/edit"
              params={{ org, project: run.projectSlug, checkId: run.checkId }}
              search={{ repair: run.id }}
            >
              <Wrench /> Review the repaired script
            </Link>
          </Button>
        )}
      </Panel>
    </Section>
  );
}
