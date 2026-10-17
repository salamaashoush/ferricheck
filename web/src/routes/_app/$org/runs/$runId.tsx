import { Link, createFileRoute } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { ArrowUpRight, Download, FileArchive, Image, Sparkles, Wrench } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, locationsQuery, runQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { KeyValue } from "#/components/app/key-value";
import { Page, PageHeader, Panel, Section } from "#/components/app/page";
import { Assertions, Insights, Tests, Timings, VitalsStrip } from "#/components/app/run-result";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge, StatusDot, TEXT } from "#/components/app/status";
import type { Tone } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Progress } from "#/components/ui/progress";
import { Spinner } from "#/components/ui/spinner";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { ms, when } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/runs/$runId")({
  loader: async ({ context, params }) => {
    const [run] = await Promise.all([
      context.queryClient.ensureQueryData(runQuery(params.org, params.runId)),
      context.queryClient.ensureQueryData(locationsQuery(params.org)),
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
  const queryClient = useQueryClient();
  const { data: run } = useSuspenseQuery(runQuery(org, runId));
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const location = run.locationId
    ? (locations.find((l) => l.id === run.locationId)?.name ?? "Unknown")
    : "Control plane";
  const detail = run.detail;
  const failed = run.status === "failed" || run.status === "error";
  const diagnose = useAction(
    () => unwrap(api.POST("/api/v1/orgs/{org}/runs/{id}/diagnose", { params: { path: { org, id: runId } } })),
    {
      onSuccess: () => void queryClient.invalidateQueries({ queryKey: runQuery(org, runId).queryKey }),
      invalidates: [keys.incidents(org)],
    },
  );
  const artifact = (name: string) => `/api/v1/orgs/${org}/runs/${runId}/artifacts/${name}`;
  const screenshots = run.artifacts.filter((a) => a.contentType.startsWith("image/"));
  const others = run.artifacts.filter((a) => !a.contentType.startsWith("image/"));
  const diagnosis = run.diagnosis;
  const tabs = [
    detail.tests && detail.tests.length > 0 && "tests",
    detail.assertions && detail.assertions.length > 0 && "assertions",
    detail.response && "response",
    detail.console && detail.console.length > 0 && "console",
    "log",
  ].filter(Boolean) as string[];
  const [tab, setTab] = useState(tabs[0]!);
  const trigger = [
    run.trigger.charAt(0).toUpperCase() + run.trigger.slice(1),
    run.attempt > 0 && `retry ${run.attempt}`,
    run.inMaintenance && "during maintenance",
  ]
    .filter(Boolean)
    .join(", ");

  return (
    <Page>
      <PageHeader
        lead={<StatusDot status={run.status} className="size-2.5" />}
        title={run.checkName}
        meta={[
          <StatusBadge key="status" status={run.status} />,
          <Timestamp key="at" iso={run.startedAt} absolute />,
          location,
          ms(run.durationMs),
          trigger,
        ]}
        actions={
          <>
            <Button variant="outline" asChild>
              <Link to="/$org/checks/$checkId" params={{ org, checkId: run.checkId }}>
                View check <ArrowUpRight />
              </Link>
            </Button>
            {failed && !diagnosis && (
              <Button onClick={() => diagnose.mutate(undefined)} disabled={diagnose.isPending}>
                {diagnose.isPending ? <Spinner /> : <Sparkles />}
                Explain this failure
              </Button>
            )}
          </>
        }
      />

      <div className="grid grid-cols-1 gap-x-10 gap-y-8 lg:grid-cols-[minmax(0,1fr)_300px]">
        <div className="min-w-0">
          {run.error && (
            <Section id="error" title="What failed">
              <div className="rounded-lg border border-l-[3px] border-l-bad bg-card px-4 py-3 font-mono type-meta break-words whitespace-pre-wrap">
                {run.error}
              </div>
            </Section>
          )}

          {diagnosis && (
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
                      to="/$org/checks/$checkId/edit"
                      params={{ org, checkId: run.checkId }}
                      search={{ repair: runId }}
                    >
                      <Wrench /> Review the repaired script
                    </Link>
                  </Button>
                )}
              </Panel>
            </Section>
          )}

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

          {screenshots.length > 0 && (
            <Section id="screenshots" title="Screenshots">
              <div className="grid gap-3 md:grid-cols-2">
                {screenshots.map((shot) => (
                  <a key={shot.name} href={artifact(shot.name)} target="_blank" rel="noreferrer" className="block">
                    <img src={artifact(shot.name)} alt={shot.name} loading="lazy" className="rounded-lg border" />
                  </a>
                ))}
              </div>
            </Section>
          )}

          <Section id="result" title="Result">
            <Tabs value={tab} onValueChange={setTab}>
              <TabsList variant="line" className="mb-1 border-b pb-0">
                {tabs.map((value) => (
                  <TabsTrigger key={value} value={value} className="capitalize">
                    {value}
                  </TabsTrigger>
                ))}
              </TabsList>
              <TabsContent value="tests" className="pt-3">
                {detail.tests && <Tests tests={detail.tests} />}
              </TabsContent>
              <TabsContent value="assertions" className="pt-3">
                {detail.assertions && <Assertions assertions={detail.assertions} />}
              </TabsContent>
              <TabsContent value="response" className="flex flex-col gap-4 pt-3">
                {detail.response && (
                  <>
                    <KeyValue
                      columns={2}
                      items={[
                        { label: "Status", value: `HTTP ${detail.response.status}` },
                        { label: "Body", value: `${detail.response.bodyBytes} bytes` },
                        ...(detail.response.certExpiresAt
                          ? [{ label: "Certificate expires", value: when(detail.response.certExpiresAt) }]
                          : []),
                      ]}
                    />
                    <CodeBlock
                      code={detail.response.headers.map(([name, value]) => `${name}: ${value}`).join("\n")}
                      label="Copy headers"
                    />
                    <CodeBlock code={detail.response.bodyPreview} wrap label="Copy body" />
                  </>
                )}
              </TabsContent>
              <TabsContent value="console" className="pt-3">
                <CodeBlock code={detail.console?.join("\n") ?? ""} label="Copy console" />
              </TabsContent>
              <TabsContent value="log" className="pt-3">
                <CodeBlock code={detail.log || "No output."} wrap label="Copy log" />
              </TabsContent>
            </Tabs>
          </Section>
        </div>

        <aside aria-label="Details" className="min-w-0">
          <Section id="details" title="Details">
            <Panel className="p-4">
              <KeyValue
                items={[
                  { label: "Started", value: <Timestamp iso={run.startedAt} absolute /> },
                  { label: "Location", value: location },
                  { label: "Duration", value: <span className="tabular-nums">{ms(run.durationMs)}</span> },
                  { label: "Trigger", value: trigger },
                  { label: "Run ID", value: <span className="font-mono type-meta break-all">{run.id}</span> },
                ]}
              />
            </Panel>
          </Section>
          {detail.timings && (
            <Section id="timing" title="Timing">
              <Panel className="p-4">
                <Timings timings={detail.timings} />
              </Panel>
            </Section>
          )}
          {others.length > 0 && (
            <Section
              id="artifacts"
              title="Artifacts"
              description={
                <>
                  Open <code className="font-mono type-meta">trace-*.zip</code> with{" "}
                  <code className="font-mono type-meta">ferridriver trace show</code>, and{" "}
                  <code className="font-mono type-meta">trace.json.gz</code> in the Chrome DevTools Performance panel.
                </>
              }
            >
              <ul className="divide-y overflow-hidden rounded-lg border bg-card">
                {others.map((file) => (
                  <li key={file.name}>
                    <a
                      href={artifact(file.name)}
                      download
                      className="flex items-center gap-2 px-3 py-2 hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none focus-visible:ring-inset"
                    >
                      {file.contentType.includes("zip") ? (
                        <FileArchive className="size-4 text-muted-foreground" />
                      ) : (
                        <Image className="size-4 text-muted-foreground" />
                      )}
                      <span className="flex-1 truncate">{file.name}</span>
                      <span className="type-meta text-faint tabular-nums">{Math.round(file.size / 1024)} KB</span>
                      <Download className="size-4 text-muted-foreground" />
                    </a>
                  </li>
                ))}
              </ul>
            </Section>
          )}
        </aside>
      </div>
    </Page>
  );
}
