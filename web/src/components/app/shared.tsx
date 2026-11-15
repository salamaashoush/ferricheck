import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { FileQuestion, ListChecks, MessageSquare } from "lucide-react";
import { Suspense, useState } from "react";
import type { ReactNode } from "react";
import type { Schemas } from "#/api/client";
import {
  browserSessionQuery,
  incidentQuery,
  postmortemQuery,
  sessionConsoleQuery,
  sessionNetworkQuery,
  suiteRunQuery,
  suiteTestsQuery,
} from "#/api/queries";
import type { SuiteAttempt, SuiteTest } from "#/api/queries";
import { Brand } from "#/components/app/brand";
import { DataTable, Truncate } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { KeyValue } from "#/components/app/key-value";
import { DetailLayout, DetailMain, DetailRail, PageHeader, Panel, Section } from "#/components/app/page";
import { ConsoleList, NetworkWaterfall } from "#/components/app/run/browser";
import { Artifacts, Verdict } from "#/components/app/run/common";
import { VideoPlayer } from "#/components/app/run/video-player";
import { SessionRail } from "#/components/app/session/header";
import { SessionReplay } from "#/components/app/session/live";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge, StatusDot, TEXT, toneOf } from "#/components/app/status";
import { Attempts, SuiteDuration, SuiteProgress, suiteRunStatus } from "#/components/app/suites";
import { Timestamp } from "#/components/app/time";
import { Timeline } from "#/components/app/timeline";
import { SegmentedControl } from "#/components/app/toolbar";
import { VisualReview } from "#/components/app/visual/review";
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle } from "#/components/ui/sheet";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { kindLabel, sessionTitle } from "#/lib/browser-sessions";
import { ms } from "#/lib/format";
import { incidentRef, incidentState } from "#/lib/incidents";
import { runStatus } from "#/lib/runs";
import type { ReviewSearch } from "#/lib/search";
import { suiteRunName, testTitle } from "#/lib/suites";
import { EVENTS } from "#/routes/_app/$org/$project/incidents/$incidentId/-incident";
import { BrowserEvidence, NetworkSection } from "#/routes/_app/$org/$project/runs/$runId/-evidence";
import { PartPanel } from "#/routes/_app/$org/$project/runs/$runId/-parts";
import { useRunPage } from "#/routes/_app/$org/$project/runs/$runId/-shared";
import { runParts } from "#/routes/_app/$org/$project/runs/$runId/-tabs";

type Shared = Schemas["SharedObject"];

/**
 * A share link's page: what the project's own page shows of one object,
 * read only, under a frame that says who shared it and until when, and
 * nothing that leads elsewhere in the project.
 */
export function SharedPage({ shared }: { shared: Shared }) {
  const org = shared.organization.slug;
  const project = shared.project.slug;
  const id = shared.objectId;
  return (
    <div className="min-h-svh bg-background">
      <header className="border-b">
        <div className="mx-auto flex max-w-6xl flex-wrap items-center justify-between gap-x-6 gap-y-2 px-4 py-3">
          <Brand />
          <p className="type-meta text-muted-foreground">
            Shared from {shared.organization.name} / {shared.project.name}
            {shared.sharedBy && <> by {shared.sharedBy}</>}, read only until{" "}
            <Timestamp iso={shared.expiresAt} absolute />.
          </p>
        </div>
      </header>
      <main className="mx-auto max-w-6xl px-4 py-8">
        <Suspense fallback={<PageSkeleton template="detail" />}>
          {shared.kind === "run" && <SharedRun org={org} project={project} id={id} location={shared.locationName} />}
          {shared.kind === "incident" && <SharedIncident org={org} project={project} id={id} />}
          {shared.kind === "suite_run" && <SharedSuiteRun org={org} project={project} id={id} />}
          {shared.kind === "session" && <SharedSession org={org} project={project} id={id} />}
        </Suspense>
      </main>
    </div>
  );
}

/** Tabs kept on the page rather than in the address, which belongs to the link. */
function PanelTabs({ label, tabs }: { label: string; tabs: { value: string; label: string; content: ReactNode }[] }) {
  const [first] = tabs;
  if (!first) return null;
  return (
    <Tabs defaultValue={first.value} aria-label={label}>
      <TabsList variant="line" className="mb-4 border-b pb-0">
        {tabs.map((tab) => (
          <TabsTrigger key={tab.value} value={tab.value}>
            {tab.label}
          </TabsTrigger>
        ))}
      </TabsList>
      {tabs.map((tab) => (
        <TabsContent key={tab.value} value={tab.value}>
          {tab.content}
        </TabsContent>
      ))}
    </Tabs>
  );
}

function SharedRun({
  org,
  project,
  id,
  location,
}: {
  org: string;
  project: string;
  id: string;
  location: string | null | undefined;
}) {
  const page = useRunPage(org, project, id, { locationName: location ?? null });
  const { run, context, shown, files, now } = page;
  const [step, setStep] = useState<{ step?: string; t?: number }>({});
  const first = runParts(run, context)[0];
  const tone = toneOf(runStatus(run));
  const result =
    first === "steps" ? (
      <BrowserEvidence
        run={run}
        network={page.network}
        script={page.script}
        frameUrl={page.frameUrl}
        screenshot={page.screenshot && page.artifactUrl(page.screenshot.name)}
        selected={step.step}
        atMs={step.t}
        onNavigate={(next, t) => setStep({ step: next, t })}
      />
    ) : first ? (
      <PartPanel part={first} page={page} org={org} />
    ) : (
      <Panel>
        <EmptyState
          icon={FileQuestion}
          title="Nothing recorded"
          description="The runner sent no evidence for this run beyond its verdict."
        />
      </Panel>
    );
  const tabs = [
    { value: "result", label: first === "steps" ? "Steps" : "Result", content: result },
    ...(page.videos.length > 0
      ? [
          {
            value: "recording",
            label: "Recording",
            content: (
              <div className="flex flex-col gap-3">
                {page.videos.map((file) => (
                  <VideoPlayer
                    key={file.name}
                    src={page.artifactUrl(file.name)}
                    name={file.name}
                    bytes={file.size}
                    expiresAt={file.expiresAt}
                    label={`the recording of ${run.checkName}`}
                  />
                ))}
              </div>
            ),
          },
        ]
      : []),
    ...((page.network?.entries?.length ?? 0) > 0
      ? [
          {
            value: "network",
            label: "Network",
            content: <NetworkSection entries={page.network?.entries ?? []} stepId={step.step} browser={page.browser} />,
          },
        ]
      : []),
    ...(page.browser
      ? [
          {
            value: "console",
            label: "Console",
            content: <ConsoleList console={page.consoleLines} pageErrors={run.detail.pageErrors ?? []} />,
          },
        ]
      : []),
    ...(run.detail.log
      ? [
          {
            value: "output",
            label: "Output",
            content: (
              <Panel>
                <pre className="overflow-x-auto p-4 font-mono type-meta whitespace-pre-wrap">{run.detail.log}</pre>
              </Panel>
            ),
          },
        ]
      : []),
  ];
  return (
    <>
      <PageHeader
        lead={<StatusDot status={shown} className="size-2.5" />}
        title={run.checkName}
        meta={[
          <StatusBadge key="status" status={shown} />,
          <Timestamp key="at" iso={run.startedAt} absolute />,
          page.location,
          ms(run.durationMs),
        ]}
      />
      <DetailLayout>
        <DetailMain>
          <Verdict
            tone={tone}
            title={
              tone === "ok"
                ? `Passed in ${ms(run.durationMs)}.`
                : (run.detail.verdict?.summary ?? run.error?.split("\n")[0] ?? "Failed.")
            }
            lines={run.detail.verdict?.observed ? [<>The page showed “{run.detail.verdict.observed}” instead.</>] : []}
          />
          <PanelTabs label="Run" tabs={tabs} />
        </DetailMain>
        <DetailRail>
          {files.length > 0 && (
            <Section id="artifacts" title="Artifacts">
              <Artifacts now={now} items={files} />
            </Section>
          )}
          <Section id="details" title="Details">
            <Panel className="p-4">
              <KeyValue
                items={[
                  { label: "Started", value: <Timestamp iso={run.startedAt} absolute /> },
                  { label: "Location", value: page.location },
                  { label: "Duration", value: <span className="tabular-nums">{ms(run.durationMs)}</span> },
                  { label: "Trigger", value: run.trigger },
                  { label: "Run ID", value: <span className="font-mono type-meta break-all">{run.id}</span> },
                ]}
              />
            </Panel>
          </Section>
        </DetailRail>
      </DetailLayout>
    </>
  );
}

function SharedIncident({ org, project, id }: { org: string; project: string; id: string }) {
  const { data: incident } = useSuspenseQuery(incidentQuery(org, project, id));
  const postmortem = useQuery(postmortemQuery(org, project, id)).data;
  const timeline = (
    <Timeline
      events={incident.events.map((event) => {
        const kind = EVENTS[event.kind] ?? { icon: MessageSquare, verb: () => event.kind.replaceAll("_", " ") };
        return {
          id: event.id,
          icon: kind.icon,
          tone: kind.tone,
          at: event.createdAt,
          title: (
            <>
              <span className="font-medium">{event.author ?? "ferricheck"}</span>{" "}
              <span className="text-muted-foreground">{kind.verb(event)}</span>
            </>
          ),
          body: event.body && !kind.quiet ? <p className="whitespace-pre-wrap">{event.body}</p> : undefined,
        };
      })}
    />
  );
  const written = postmortem && postmortem.state !== "none" && postmortem.body.trim();
  return (
    <>
      <PageHeader
        lead={<StatusDot status={incidentState(incident)} className="size-2.5" />}
        title={incident.title}
        meta={[
          <span key="ref" className="font-medium tabular-nums">
            {incidentRef(incident)}
          </span>,
          <StatusBadge key="status" status={incidentState(incident)} />,
          <span key="check">{incident.checkName ?? "Opened by hand"}</span>,
        ]}
      />
      <DetailLayout>
        <DetailMain>
          <PanelTabs
            label="Incident"
            tabs={[
              { value: "timeline", label: "Timeline", content: timeline },
              ...(written
                ? [
                    {
                      value: "postmortem",
                      label: "Postmortem",
                      content: (
                        <Panel className="p-4">
                          <div className="type-prose whitespace-pre-wrap">{postmortem.body}</div>
                        </Panel>
                      ),
                    },
                  ]
                : []),
            ]}
          />
        </DetailMain>
        <DetailRail>
          <Section id="details" title="Details">
            <Panel className="p-4">
              <KeyValue
                items={[
                  { label: "Severity", value: <StatusBadge status={incident.severity} /> },
                  { label: "Opened", value: <Timestamp iso={incident.openedAt} absolute /> },
                  ...(incident.acknowledgedAt
                    ? [
                        {
                          label: "Acknowledged",
                          value: (
                            <>
                              <Timestamp iso={incident.acknowledgedAt} absolute />
                              {incident.acknowledgedBy && (
                                <div className="text-muted-foreground">by {incident.acknowledgedBy}</div>
                              )}
                            </>
                          ),
                        },
                      ]
                    : []),
                  ...(incident.resolvedAt
                    ? [
                        {
                          label: incident.resolution === "not_an_incident" ? "Not an incident" : "Resolved",
                          value: <Timestamp iso={incident.resolvedAt} absolute />,
                        },
                      ]
                    : []),
                  ...(incident.assignee ? [{ label: "Assignee", value: incident.assignee }] : []),
                ]}
              />
            </Panel>
          </Section>
        </DetailRail>
      </DetailLayout>
    </>
  );
}

const FILTERS = ["failed", "flaky", "all"] as const;

function SharedSuiteRun({ org, project, id }: { org: string; project: string; id: string }) {
  const { data: run } = useSuspenseQuery(suiteRunQuery(org, project, id));
  const tests = useQuery(suiteTestsQuery(org, project, id));
  const [filter, setFilter] = useState<(typeof FILTERS)[number]>(
    run.counts.failed > 0 ? "failed" : run.counts.flaky > 0 ? "flaky" : "all",
  );
  const [selected, setSelected] = useState<SuiteTest | null>(null);
  const [review, setReview] = useState<ReviewSearch>({});
  const rows = tests.data?.filter((test) =>
    filter === "failed"
      ? test.outcome === "failed" || test.outcome === "muted"
      : filter === "flaky"
        ? test.outcome === "flaky"
        : true,
  );
  const artifactUrl = (attempt: SuiteAttempt, name: string) =>
    `/api/v1/orgs/${org}/projects/${project}/suite-runs/${id}/results/${attempt.resultId}/artifacts/${name}`;
  const columns: Column<SuiteTest>[] = [
    { id: "outcome", header: "Outcome", width: "w-28", cell: (test) => <StatusBadge status={test.outcome} /> },
    {
      id: "test",
      header: "Test",
      grow: true,
      cell: (test) => (
        <button
          type="button"
          onClick={() => setSelected(test)}
          className="block max-w-full truncate text-left font-medium text-link hover:underline"
        >
          {testTitle(test.titlePath)}
        </button>
      ),
    },
    {
      id: "detail",
      header: "Failure or file",
      hideBelow: "lg",
      width: "w-72 max-w-72",
      cell: (test) =>
        test.error && test.outcome !== "passed" && test.outcome !== "flaky" ? (
          <Truncate className={TEXT.bad}>{test.error.split("\n")[0]}</Truncate>
        ) : (
          <Truncate className="font-mono type-meta text-muted-foreground">
            {test.line ? `${test.file}:${test.line}` : test.file}
          </Truncate>
        ),
    },
    { id: "duration", header: "Duration", align: "end", cell: (test) => ms(test.durationMs) },
  ];
  return (
    <>
      <PageHeader
        lead={<StatusDot status={suiteRunStatus(run)} className="size-2.5" />}
        title={suiteRunName(run)}
        meta={[
          <StatusBadge key="status" status={suiteRunStatus(run)} />,
          <span key="suite">{run.suite.name}</span>,
          ...(run.ci.branch
            ? [
                <span key="branch" className="font-mono type-meta">
                  {run.ci.branch}
                </span>,
              ]
            : []),
          <SuiteDuration key="duration" run={run} />,
        ]}
      />
      <div className="mb-6">
        <SuiteProgress counts={run.counts} />
      </div>
      <PanelTabs
        label="Suite run"
        tabs={[
          {
            value: "tests",
            label: "Tests",
            content: (
              <>
                <div className="mb-3 flex justify-end">
                  <SegmentedControl
                    label="Tests"
                    size="sm"
                    value={filter}
                    onChange={setFilter}
                    items={[
                      { value: "failed", label: "Failed", tone: "bad", count: run.counts.failed },
                      { value: "flaky", label: "Flaky", tone: "warn", count: run.counts.flaky },
                      { value: "all", label: "All", count: run.counts.total },
                    ]}
                  />
                </div>
                <DataTable
                  label="Tests"
                  rows={rows}
                  rowKey={(test) => test.testId}
                  loading={tests.isPending}
                  error={tests.error}
                  onRetry={() => void tests.refetch()}
                  columns={columns}
                  empty={<EmptyState icon={ListChecks} title="No tests here" />}
                />
              </>
            ),
          },
          {
            value: "visual",
            label: run.visual?.total ? `Visual (${run.visual.total})` : "Visual",
            content: (
              <VisualReview
                org={org}
                project={project}
                scope={{ suiteRun: id }}
                shared={{ suiteRun: id }}
                title="Visual review"
                meta={[]}
                canReview={false}
                defaultBranch={run.ci.branch ?? "its branch"}
                search={review}
                onSearch={(next) => setReview((previous) => ({ ...previous, ...next }))}
                emptyDescription="This run took no screenshots."
              />
            ),
          },
        ]}
      />
      <Sheet open={!!selected} onOpenChange={(open) => !open && setSelected(null)}>
        <SheetContent className="w-full overflow-y-auto sm:max-w-xl">
          {selected && (
            <>
              <SheetHeader>
                <SheetTitle className="flex items-center gap-2">
                  <StatusDot tone={toneOf(selected.outcome)} />
                  {testTitle(selected.titlePath)}
                </SheetTitle>
                <SheetDescription className="font-mono type-meta">
                  {selected.line ? `${selected.file}:${selected.line}` : selected.file}
                </SheetDescription>
              </SheetHeader>
              <div className="flex flex-col gap-4 px-4 pb-6">
                <Attempts attempts={selected.attempts} artifactUrl={artifactUrl} />
              </div>
            </>
          )}
        </SheetContent>
      </Sheet>
    </>
  );
}

function SharedSession({ org, project, id }: { org: string; project: string; id: string }) {
  const { data: session } = useSuspenseQuery(browserSessionQuery(org, project, id));
  const logged = useQuery(sessionConsoleQuery(org, project, id)).data;
  const network = useQuery(sessionNetworkQuery(org, project, id)).data;
  return (
    <>
      <PageHeader
        title={sessionTitle(session)}
        meta={[
          <StatusBadge key="status" status={session.status} />,
          <span key="kind">{kindLabel(session)}</span>,
          ...(session.startedAt ? [<Timestamp key="at" iso={session.startedAt} absolute />] : []),
        ]}
      />
      <DetailLayout>
        <DetailMain>
          <PanelTabs
            label="Session"
            tabs={[
              {
                value: "replay",
                label: "Replay",
                content: <SessionReplay org={org} project={project} session={session} />,
              },
              {
                value: "console",
                label: "Console",
                content: <ConsoleList console={logged?.entries ?? []} pageErrors={[]} />,
              },
              {
                value: "network",
                label: "Network",
                content: <NetworkWaterfall entries={network?.entries ?? []} filter="all" />,
              },
            ]}
          />
        </DetailMain>
        <DetailRail>
          <SessionRail org={org} project={project} session={session} />
        </DetailRail>
      </DetailLayout>
    </>
  );
}
