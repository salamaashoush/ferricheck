import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useCallback, useMemo, useState } from "react";
import type { ReactNode } from "react";
import { ArrowUpRight, ChevronLeft, ChevronRight, Sparkles, Wrench } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import {
  checkQuery,
  keys,
  locationNamesQuery,
  runContextQuery,
  runNetworkQuery,
  runQuery,
  runTestsQuery,
} from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { KeyValue } from "#/components/app/key-value";
import { DetailLayout, DetailMain, DetailRail, Page, PageHeader, Panel, Section } from "#/components/app/page";
import { Insights, Tests, Timings, VitalsStrip } from "#/components/app/run-result";
import {
  ConsoleList,
  FramePlayer,
  NetworkWaterfall,
  StepList,
  requestFailed,
  stepAt,
} from "#/components/app/run/browser";
import type { NetworkFilter } from "#/components/app/run/browser";
import {
  Artifacts,
  Differences,
  LocationResult,
  PhaseLegend,
  RecentRuns,
  Redacted,
  Verdict,
  artifactKind,
} from "#/components/app/run/common";
import {
  AssertionTable,
  Body,
  Exchange,
  Headers,
  HopChain,
  TlsDetails,
  contentTypeOf,
} from "#/components/app/run/http";
import { AccessibilityEvidence } from "#/components/app/run/accessibility";
import { ApiSteps, DnsRecords, TcpConversation } from "#/components/app/run/kinds";
import { attemptsLine, differences, streakLine } from "#/components/app/run/story";
import { RunTests } from "#/components/app/run/tests";
import { VideoPlayer } from "#/components/app/run/video-player";
import type { Frame, NetworkEntry, NetworkLog, Run, RunContext, Step } from "#/components/app/run/types";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge, StatusDot, TEXT, runStatus, statusLabel, toneOf } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { SegmentedControl } from "#/components/app/toolbar";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Progress } from "#/components/ui/progress";
import { Spinner } from "#/components/ui/spinner";
import { Tabs, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { clock, ms, when } from "#/lib/format";

/** Where heartbeat results are recorded: the control plane, not a runner. */
const CONTROL_PLANE = "00000000-0000-0000-0000-000000000001";

export const Route = createFileRoute("/_app/$org/runs/$runId")({
  validateSearch: z.object({
    step: z.string().optional(),
    t: z.number().optional(),
    test: z.string().optional(),
  }),
  loader: async ({ context, params }) => {
    const [run] = await Promise.all([
      context.queryClient.ensureQueryData(runQuery(params.org, params.runId)),
      context.queryClient.ensureQueryData(locationNamesQuery(params.org)),
      context.queryClient.ensureQueryData(runContextQuery(params.org, params.runId)),
    ]);
    return { crumb: run.checkName };
  },
  head: ({ loaderData }) => ({ meta: [{ title: `${loaderData?.crumb ?? "Run"} run · ferricheck` }] }),
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: RunDetail,
});

const CATEGORY: Record<string, { label: string; tone: Tone }> = {
  app_regression: { label: "Users are affected", tone: "bad" },
  check_drift: { label: "The check is out of date", tone: "warn" },
  network: { label: "Network between runner and site", tone: "warn" },
  flaky: { label: "Timing-dependent", tone: "neutral" },
  unknown: { label: "Unclear", tone: "neutral" },
};

function RunDetail() {
  const { org, runId } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const queryClient = useQueryClient();
  const { data: run } = useSuspenseQuery(runQuery(org, runId));
  const { data: locations } = useSuspenseQuery(locationNamesQuery(org));
  const { data: context } = useSuspenseQuery(runContextQuery(org, runId));
  const hasLog = run.artifacts.some((a) => a.name === "detail.json.gz");
  const { data: network } = useQuery({ ...runNetworkQuery(org, runId), enabled: hasLog });
  const browser = run.checkKind === "browser";
  const { data: check } = useQuery({ ...checkQuery(org, run.checkId), enabled: browser });
  const { data: tests } = useQuery({ ...runTestsQuery(org, runId), enabled: browser });

  const locationName = useCallback(
    (id: string | null | undefined) =>
      !id || id === CONTROL_PLANE ? "Control plane" : (locations.find((l) => l.id === id)?.name ?? "Unknown"),
    [locations],
  );
  const location = locationName(run.locationId);
  const detail = run.detail;
  const shown = runStatus(run);
  const failed = shown === "failed" || shown === "error";
  const now = Date.now();
  const artifactUrl = (name: string) => `/api/v1/orgs/${org}/runs/${runId}/artifacts/${name}`;
  const frameUrl = (frame: Frame) => `${artifactUrl(frame.trace)}/entries/${encodeURIComponent(frame.entry)}`;
  const files = run.artifacts
    .filter((a) => artifactKind(a) !== "detail")
    .map((a) => ({ ...a, kind: artifactKind(a), href: artifactUrl(a.name) }));
  const live = run.artifacts.filter((a) => !a.expiresAt || new Date(a.expiresAt).getTime() > now);
  const trace = live.find((a) => artifactKind(a) === "trace");
  const screenshot = live.find((a) => artifactKind(a) === "screenshot");
  const videos = live.filter((a) => artifactKind(a) === "video");
  const script =
    check && check.config && "script" in check.config && check.version === run.checkVersion
      ? (check.config as { script: string }).script
      : undefined;

  const diagnose = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/runs/{id}/diagnose", { params: { path: { org, id: runId } } })),
    {
      onSuccess: () => void queryClient.invalidateQueries({ queryKey: runQuery(org, runId).queryKey }),
      invalidates: [keys.incidents(org)],
    },
  );
  const trigger = [
    run.trigger.charAt(0).toUpperCase() + run.trigger.slice(1),
    run.attempt > 0 && `attempt ${run.attempt + 1}`,
    run.inMaintenance && "during maintenance",
    run.flaky && "flaky: passed only after a failed attempt",
  ]
    .filter(Boolean)
    .join(", ");

  const diffItems = context.diff
    ? differences(context.diff, { now: run.checkVersion, before: context.lastPassVersion })
    : [];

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
            <div className="flex">
              <NavButton org={org} id={context.previous} label={`Previous run at ${location}`}>
                <ChevronLeft />
              </NavButton>
              <NavButton org={org} id={context.next} label={`Next run at ${location}`}>
                <ChevronRight />
              </NavButton>
            </div>
            <Button variant="outline" asChild>
              <Link to="/$org/checks/$checkId" params={{ org, checkId: run.checkId }}>
                View check <ArrowUpRight />
              </Link>
            </Button>
            {failed && !run.diagnosis && (
              <Button onClick={() => diagnose.mutate(undefined)} disabled={diagnose.isPending}>
                {diagnose.isPending ? <Spinner /> : <Sparkles />}
                Explain this failure
              </Button>
            )}
          </>
        }
      />

      <DetailLayout>
        <DetailMain>
          <div className="flex flex-col gap-6">
            <RunVerdict run={run} context={context} location={location} locationName={locationName} />
            {context.attempts.length > 1 && <Attempts org={org} run={run} attempts={context.attempts} />}
          </div>

          {run.diagnosis && <Diagnosis org={org} run={run} />}

          {run.checkKind === "browser" && (
            <BrowserEvidence
              run={run}
              network={network}
              script={script}
              frameUrl={frameUrl}
              screenshot={screenshot && artifactUrl(screenshot.name)}
              selected={search.step}
              atMs={search.t}
              onNavigate={(step, t) =>
                void navigate({ search: (prev) => ({ ...prev, step, t }), replace: true, resetScroll: false })
              }
              recordedTests={(tests?.length ?? 0) > 0}
            />
          )}

          {videos.length > 0 && (
            <Section
              id="recording"
              title="Recording"
              description={videos.length > 1 ? "Each test's video; its attempts below list it too." : undefined}
            >
              <div className="flex flex-col gap-3">
                {videos.map((file) => (
                  <VideoPlayer
                    key={file.name}
                    src={artifactUrl(file.name)}
                    name={file.name}
                    bytes={file.size}
                    expiresAt={file.expiresAt}
                    label={`the recording of ${run.checkName}`}
                  />
                ))}
              </div>
            </Section>
          )}

          {browser && tests && tests.length > 0 && (
            <RunTests
              org={org}
              runId={runId}
              tests={tests}
              selected={search.test}
              onSelect={(test) =>
                void navigate({ search: (prev) => ({ ...prev, test }), replace: true, resetScroll: false })
              }
              locationName={locationName}
            />
          )}

          {run.checkKind === "http" && detail.assertions && detail.assertions.length > 0 && (
            <Section id="assertions" title="Assertions">
              <AssertionTable assertions={detail.assertions} />
            </Section>
          )}

          {failed && diffItems.length > 0 && context.lastPass && (
            <Section
              id="compare"
              title="Compared with the last pass"
              description={`${when(context.lastPass.startedAt)} at ${location}.`}
            >
              <Differences items={diffItems} />
            </Section>
          )}

          {run.checkKind === "http" && <HttpEvidence run={run} context={context} />}
          {run.checkKind === "tcp" && detail.timings && (
            <Section id="timing" title="Timing">
              <Panel className="p-4">
                <Timings timings={detail.timings} />
              </Panel>
            </Section>
          )}
          {detail.tcp && (
            <Section id="conversation" title="Connection">
              <TcpConversation exchange={detail.tcp} />
            </Section>
          )}
          {(run.checkKind === "dns" || run.checkKind === "ssl" || run.checkKind === "tcp") &&
            detail.assertions &&
            detail.assertions.length > 0 && (
              <Section id="assertions" title="Assertions">
                <AssertionTable assertions={detail.assertions} />
              </Section>
            )}
          {detail.dns && (
            <Section id="records" title="Answer">
              <DnsRecords answer={detail.dns} />
            </Section>
          )}
          {detail.certificate && (
            <Section id="certificate" title="Certificate">
              <TlsDetails tls={detail.certificate} now={now} />
            </Section>
          )}
          {detail.apiSteps && detail.apiSteps.length > 0 && (
            <Section id="requests" title="Requests" description="In order; the run stopped at the first that failed.">
              <ApiSteps steps={detail.apiSteps} />
            </Section>
          )}
          {run.checkKind === "heartbeat" && <HeartbeatEvidence org={org} run={run} context={context} />}
          {run.checkKind === "performance" && <PerformanceEvidence run={run} />}
          {run.checkKind === "accessibility" && detail.accessibility && (
            <AccessibilityEvidence
              audit={detail.accessibility}
              diff={context.diff?.accessibility}
              screenshot={screenshot && artifactUrl(screenshot.name)}
            />
          )}

          {network?.entries && network.entries.length > 0 && (
            <NetworkSection entries={network.entries} stepId={search.step} browser={browser} />
          )}
          {browser && (
            <Section id="console" title="Console and errors">
              <ConsoleList console={network?.console ?? detail.console ?? []} pageErrors={detail.pageErrors ?? []} />
            </Section>
          )}
          {trace && <TraceSection url={artifactUrl(trace.name)} size={trace.size} />}

          {detail.log && (
            <Section id="log" title="Runner output">
              <details>
                <summary className="cursor-pointer text-muted-foreground">Show what the runner printed</summary>
                <CodeBlock className="mt-2" code={detail.log} wrap label="Copy log" />
              </details>
            </Section>
          )}
        </DetailMain>

        <DetailRail>
          {context.siblings.length > 0 && (
            <Section id="elsewhere" title="Same time elsewhere">
              <Panel className="flex flex-col gap-2 p-4">
                <LocationResult name={location} status={shown} durationMs={run.durationMs} />
                {context.siblings.map((sibling) => (
                  <Link
                    key={sibling.id}
                    to="/$org/runs/$runId"
                    params={{ org, runId: sibling.id }}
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
                <RecentRuns org={org} runs={context.recent} current={runId} />
              </Panel>
            </Section>
          )}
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

const BROWSERS: Record<string, string> = { chromium: "Chromium", firefox: "Firefox", webkit: "WebKit" };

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
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        {id ? (
          <Button variant="ghost" size="icon" aria-label={label} asChild>
            <Link to="/$org/runs/$runId" params={{ org, runId: id }}>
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

function RunVerdict({
  run,
  context,
  location,
  locationName,
}: {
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
  if (runStatus(run) === "not_judged") {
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
        <ErrorTitle
          text={verdict?.summary ?? run.error ?? (tone === "warn" ? "Slower than the degraded limit." : "Failed.")}
        />
      }
      lines={lines}
      footer={footer}
    />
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
              <Link to="/$org/runs/$runId" params={{ org, runId: attempt.id }}>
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
            <Link to="/$org/checks/$checkId/edit" params={{ org, checkId: run.checkId }} search={{ repair: run.id }}>
              <Wrench /> Review the repaired script
            </Link>
          </Button>
        )}
      </Panel>
    </Section>
  );
}

function BrowserEvidence({
  run,
  network,
  script,
  frameUrl,
  screenshot,
  selected,
  atMs,
  onNavigate,
  recordedTests,
}: {
  run: Run;
  network: NetworkLog | null | undefined;
  script: string | undefined;
  frameUrl: (frame: Frame) => string;
  screenshot: string | undefined;
  selected: string | undefined;
  atMs: number | undefined;
  onNavigate: (step: string | undefined, t: number | undefined) => void;
  /** The run's tests are listed with their attempts below. */
  recordedTests: boolean;
}) {
  const steps = run.detail.steps ?? [];
  const frames = network?.frames ?? [];
  const failing = steps.find((s) => s.status !== "passed");
  const open = selected ?? (selected === undefined ? failing?.id : undefined);
  const at = atMs ?? (failing ? failing.startMs + failing.durationMs : 0);
  const onSelect = useCallback(
    (step: Step) => onNavigate(step.id === open ? "" : step.id, step.startMs + step.durationMs),
    [onNavigate, open],
  );
  const onSeek = useCallback((value: number) => onNavigate(stepAt(steps, value)?.id, value), [onNavigate, steps]);
  if (steps.length === 0) {
    return (
      <>
        {screenshot && (
          <Section id="screenshot" title="Screenshot">
            <img src={screenshot} alt="The page when the run ended" className="rounded-lg border" />
          </Section>
        )}
        {!recordedTests && run.detail.tests && run.detail.tests.length > 0 && (
          <Section id="tests" title="Tests">
            <Tests tests={run.detail.tests} />
          </Section>
        )}
      </>
    );
  }
  return (
    <Section
      id="steps"
      title="Steps"
      description={frames.length > 0 ? "Select a step, or drag along the ruler, to see the page." : undefined}
    >
      <div className="flex flex-col gap-3">
        {frames.length > 0 ? (
          <FramePlayer steps={steps} frames={frames} frameUrl={frameUrl} atMs={at} onSeek={onSeek} />
        ) : (
          screenshot && <img src={screenshot} alt="The page when the run ended" className="rounded-lg border" />
        )}
        <StepList
          steps={steps}
          network={network?.entries}
          script={script}
          selected={open || undefined}
          onSelect={onSelect}
          frameUrl={frameUrl}
        />
      </div>
    </Section>
  );
}

function NetworkSection({
  entries,
  stepId,
  browser,
}: {
  entries: NetworkEntry[];
  stepId: string | undefined;
  browser: boolean;
}) {
  const [filter, setFilter] = useState<NetworkFilter>("all");
  const failures = useMemo(() => entries.filter(requestFailed).length, [entries]);
  return (
    <Section
      id="network"
      title="Network"
      description={`${entries.length} requests, ${failures} failed`}
      actions={
        <SegmentedControl
          label="Requests to show"
          size="sm"
          value={filter}
          onChange={setFilter}
          items={[
            { value: "all", label: "All", count: entries.length },
            { value: "failed", label: "Failed", count: failures },
            ...(browser ? [{ value: "step" as const, label: "Selected step" }] : []),
          ]}
        />
      }
    >
      <div className="flex flex-col gap-2">
        <NetworkWaterfall entries={entries} filter={filter} stepId={stepId} />
        <PhaseLegend />
      </div>
    </Section>
  );
}

function HttpEvidence({ run, context }: { run: Run; context: RunContext }) {
  const detail = run.detail;
  const exchange = detail.exchange;
  const reference = context.lastPass ? [{ label: "Last pass", ms: context.lastPass.durationMs }] : [];
  if (!exchange) {
    return detail.response ? (
      <Section id="response" title="Response">
        <div className="flex flex-col gap-3">
          {detail.timings && (
            <Panel className="p-4">
              <Timings timings={detail.timings} />
            </Panel>
          )}
          <Panel className="p-4">
            <Headers headers={detail.response.headers} />
          </Panel>
          <Body body={detail.response.bodyPreview} contentType={contentTypeOf(detail.response.headers)} />
        </div>
      </Section>
    ) : null;
  }
  return (
    <>
      <Section
        id="timing"
        title="Requests and timing"
        description={[
          exchange.hops.length === 1 ? "One request" : `${exchange.hops.length} requests`,
          exchange.hops.length > 1 && `${exchange.hops.length - 1} redirect${exchange.hops.length > 2 ? "s" : ""}`,
          context.lastPass && `Dashed line: the last pass (${ms(context.lastPass.durationMs)})`,
        ]
          .filter(Boolean)
          .join(". ")}
      >
        <div className="flex flex-col gap-2">
          <HopChain hops={exchange.hops} reference={reference} />
          <PhaseLegend />
        </div>
      </Section>
      <Section id="exchange" title="Request and response">
        <Exchange exchange={exchange} response={detail.response} assertions={detail.assertions ?? []} />
      </Section>
    </>
  );
}

function HeartbeatEvidence({ org, run, context }: { org: string; run: Run; context: RunContext }) {
  const ping = run.detail.ping;
  return (
    <>
      {ping && (
        <Section id="ping" title="Ping">
          <Panel className="p-4">
            <KeyValue
              columns={2}
              items={[
                { label: "Method", value: <span className="font-mono type-meta">{ping.method}</span> },
                { label: "From", value: <span className="font-mono type-meta">{ping.address ?? "Unknown"}</span> },
                { label: "Client", value: <span className="break-all">{ping.userAgent ?? "Not sent"}</span> },
              ]}
            />
          </Panel>
          {run.detail.log && <CodeBlock className="mt-3" code={run.detail.log} wrap label="Copy body" />}
        </Section>
      )}
      <Section id="pings" title="Recent pings and misses" description="The last 10, newest first.">
        <Panel className="divide-y">
          {context.recent
            .slice(-10)
            .reverse()
            .map((entry) => (
              <Link
                key={entry.id}
                to="/$org/runs/$runId"
                params={{ org, runId: entry.id }}
                className="flex items-center gap-3 px-4 py-2 hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none focus-visible:ring-inset"
                aria-current={entry.id === run.id ? "page" : undefined}
              >
                <StatusBadge status={entry.status} label={entry.status === "passed" ? "Ping" : "Missed"} />
                <span className="min-w-0 flex-1 truncate text-muted-foreground">{entry.error ?? ""}</span>
                <span className="type-meta text-faint tabular-nums">{when(entry.startedAt)}</span>
              </Link>
            ))}
        </Panel>
      </Section>
    </>
  );
}

function PerformanceEvidence({ run }: { run: Run }) {
  const detail = run.detail;
  return (
    <>
      {detail.webVitals && (
        <Section
          id="vitals"
          title="Web Vitals"
          description="Measured from a Chromium performance trace of the page load."
        >
          <VitalsStrip vitals={detail.webVitals} />
        </Section>
      )}
      {detail.insights && detail.insights.length > 0 && (
        <Section id="insights" title="Insights" description="What DevTools would flag about this load.">
          <Panel className="p-4">
            <Insights insights={detail.insights} />
          </Panel>
        </Section>
      )}
    </>
  );
}

function TraceSection({ url, size }: { url: string; size: number }) {
  const [open, setOpen] = useState(false);
  const src = `/trace/index.html?trace=${encodeURIComponent(url)}`;
  return (
    <Section
      id="trace"
      title="Trace"
      description="Every action with its DOM snapshots, in the Playwright trace viewer."
      actions={
        <Button variant="outline" size="sm" asChild>
          <a href={src} target="_blank" rel="noreferrer">
            Open in new tab <ArrowUpRight />
          </a>
        </Button>
      }
    >
      {open ? (
        <iframe title="Trace viewer" src={src} className="h-[640px] w-full rounded-lg border bg-card" />
      ) : (
        <Panel className="flex flex-wrap items-center gap-3 px-4 py-3">
          <span className="text-muted-foreground">
            The trace is {Math.round(size / 1024)} KB and loads in the viewer when you open it.
          </span>
          <Button variant="outline" size="sm" className="ml-auto" onClick={() => setOpen(true)}>
            Open trace viewer
          </Button>
        </Panel>
      )}
    </Section>
  );
}
