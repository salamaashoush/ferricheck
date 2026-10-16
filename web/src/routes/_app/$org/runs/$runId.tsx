import { Link, createFileRoute } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { Download, FileArchive, Image, Sparkles, Wrench } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { keys, locationsQuery, runQuery } from "#/api/queries";
import { Page, PageHeader } from "#/components/app/page";
import { Assertions, Insights, Tests, Timings, VitalsCards } from "#/components/app/run-result";
import { StatusBadge } from "#/components/app/status";
import { useAction } from "#/hooks/use-action";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { Progress } from "#/components/ui/progress";
import { Spinner } from "#/components/ui/spinner";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "#/components/ui/tabs";
import { ms, when } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/runs/$runId")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(runQuery(params.org, params.runId)),
      context.queryClient.ensureQueryData(locationsQuery(params.org)),
    ]),
  head: () => ({ meta: [{ title: "Run · ferricheck" }] }),
  component: RunDetail,
});

const CATEGORY: Record<string, { label: string; tone: string }> = {
  app_regression: { label: "Users are affected", tone: "text-destructive" },
  check_drift: { label: "The check is out of date", tone: "text-warning" },
  network: { label: "Network between runner and site", tone: "text-warning" },
  flaky: { label: "Timing-dependent", tone: "text-muted-foreground" },
  unknown: { label: "Unclear", tone: "text-muted-foreground" },
};

function RunDetail() {
  const { org, runId } = Route.useParams();
  const queryClient = useQueryClient();
  const { data: run } = useSuspenseQuery(runQuery(org, runId));
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const location = locations.find((l) => l.id === run.locationId)?.name ?? "Control plane";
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

  return (
    <Page>
      <PageHeader
        title={
          <span className="flex items-center gap-3">
            <StatusBadge status={run.status} className="text-sm" />
            <Link to="/$org/checks/$checkId" params={{ org, checkId: run.checkId }} className="hover:underline">
              {run.checkName}
            </Link>
          </span>
        }
        description={
          <span>
            {when(run.startedAt)} · {location} · {ms(run.durationMs)} ·{" "}
            <span className="capitalize">{run.trigger}</span>
            {run.attempt > 0 && ` · retry ${run.attempt}`}
            {run.inMaintenance && " · during maintenance"}
          </span>
        }
        actions={
          failed &&
          !diagnosis && (
            <Button onClick={() => diagnose.mutate(undefined)} disabled={diagnose.isPending}>
              {diagnose.isPending ? <Spinner /> : <Sparkles />}
              Explain this failure
            </Button>
          )
        }
      />
      <div className="grid gap-4 lg:grid-cols-[1fr_340px]">
        <div className="flex flex-col gap-4">
          {run.error && (
            <Card className="border-destructive/40">
              <CardHeader>
                <CardTitle className="text-base">What failed</CardTitle>
              </CardHeader>
              <CardContent>
                <pre className="overflow-x-auto font-mono text-xs whitespace-pre-wrap">{run.error}</pre>
              </CardContent>
            </Card>
          )}
          {diagnosis && (
            <Card className="border-primary/30">
              <CardHeader>
                <CardTitle className="flex items-center gap-2 text-base">
                  <Sparkles className="size-4" /> Diagnosis
                </CardTitle>
                <CardDescription className={CATEGORY[diagnosis.category]?.tone}>
                  {CATEGORY[diagnosis.category]?.label} · {Math.round(diagnosis.confidence * 100)}% confident
                </CardDescription>
              </CardHeader>
              <CardContent className="flex flex-col gap-3">
                <p className="text-sm">{diagnosis.summary}</p>
                <Progress value={diagnosis.confidence * 100} className="h-1" />
                {diagnosis.repairedScript && (
                  <Button variant="outline" asChild className="w-fit">
                    <Link
                      to="/$org/checks/$checkId/edit"
                      params={{ org, checkId: run.checkId }}
                      search={{ repair: runId }}
                    >
                      <Wrench /> Review the repaired script
                    </Link>
                  </Button>
                )}
              </CardContent>
            </Card>
          )}
          {detail.webVitals && (
            <Card>
              <CardHeader>
                <CardTitle className="text-base">Web Vitals</CardTitle>
                <CardDescription>Measured from a Chromium performance trace of the page load.</CardDescription>
              </CardHeader>
              <CardContent>
                <VitalsCards vitals={detail.webVitals} />
              </CardContent>
            </Card>
          )}
          {detail.insights && detail.insights.length > 0 && (
            <Card>
              <CardHeader>
                <CardTitle className="text-base">Insights</CardTitle>
                <CardDescription>What DevTools would flag about this load.</CardDescription>
              </CardHeader>
              <CardContent>
                <Insights insights={detail.insights} />
              </CardContent>
            </Card>
          )}
          {screenshots.length > 0 && (
            <Card>
              <CardHeader>
                <CardTitle className="text-base">Screenshots</CardTitle>
              </CardHeader>
              <CardContent className="grid gap-3 md:grid-cols-2">
                {screenshots.map((shot) => (
                  <a key={shot.name} href={artifact(shot.name)} target="_blank" rel="noreferrer">
                    <img src={artifact(shot.name)} alt={shot.name} loading="lazy" className="rounded-md border" />
                  </a>
                ))}
              </CardContent>
            </Card>
          )}
          <Card>
            <CardContent>
              <Tabs defaultValue={detail.tests?.length ? "tests" : detail.assertions?.length ? "assertions" : "log"}>
                <TabsList>
                  {detail.tests && detail.tests.length > 0 && <TabsTrigger value="tests">Tests</TabsTrigger>}
                  {detail.assertions && detail.assertions.length > 0 && (
                    <TabsTrigger value="assertions">Assertions</TabsTrigger>
                  )}
                  {detail.response && <TabsTrigger value="response">Response</TabsTrigger>}
                  {detail.console && detail.console.length > 0 && <TabsTrigger value="console">Console</TabsTrigger>}
                  <TabsTrigger value="log">Log</TabsTrigger>
                </TabsList>
                <TabsContent value="tests" className="pt-3">
                  {detail.tests && <Tests tests={detail.tests} />}
                </TabsContent>
                <TabsContent value="assertions" className="pt-3">
                  {detail.assertions && <Assertions assertions={detail.assertions} />}
                </TabsContent>
                <TabsContent value="response" className="flex flex-col gap-3 pt-3">
                  {detail.response && (
                    <>
                      <div className="flex flex-wrap gap-2 text-xs">
                        <Badge variant="outline">HTTP {detail.response.status}</Badge>
                        <Badge variant="outline">{detail.response.bodyBytes} bytes</Badge>
                        {detail.response.certExpiresAt && (
                          <Badge variant="outline">certificate until {when(detail.response.certExpiresAt)}</Badge>
                        )}
                      </div>
                      <table className="text-xs">
                        <tbody>
                          {detail.response.headers.map(([name, value]) => (
                            <tr key={name + value}>
                              <td className="pr-4 align-top font-mono text-muted-foreground">{name}</td>
                              <td className="font-mono break-all">{value}</td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                      <pre className="max-h-96 overflow-auto rounded bg-muted p-3 text-xs whitespace-pre-wrap">
                        {detail.response.bodyPreview}
                      </pre>
                    </>
                  )}
                </TabsContent>
                <TabsContent value="console" className="pt-3">
                  <pre className="max-h-96 overflow-auto rounded bg-muted p-3 font-mono text-xs">
                    {detail.console?.join("\n")}
                  </pre>
                </TabsContent>
                <TabsContent value="log" className="pt-3">
                  <pre className="max-h-[32rem] overflow-auto rounded bg-muted p-3 font-mono text-xs whitespace-pre-wrap">
                    {detail.log || "No output."}
                  </pre>
                </TabsContent>
              </Tabs>
            </CardContent>
          </Card>
        </div>
        <div className="flex flex-col gap-4">
          {detail.timings && (
            <Card>
              <CardHeader>
                <CardTitle className="text-base">Timing</CardTitle>
              </CardHeader>
              <CardContent>
                <Timings timings={detail.timings} />
              </CardContent>
            </Card>
          )}
          {others.length > 0 && (
            <Card>
              <CardHeader>
                <CardTitle className="text-base">Artifacts</CardTitle>
                <CardDescription>
                  Open <code>trace-*.zip</code> with <code>ferridriver trace show</code>, and <code>trace.json.gz</code>{" "}
                  in the Chrome DevTools Performance panel.
                </CardDescription>
              </CardHeader>
              <CardContent className="flex flex-col gap-2">
                {others.map((file) => (
                  <a
                    key={file.name}
                    href={artifact(file.name)}
                    download
                    className="flex items-center gap-2 rounded-md border p-2 text-sm hover:bg-muted"
                  >
                    {file.contentType.includes("zip") ? (
                      <FileArchive className="size-4" />
                    ) : (
                      <Image className="size-4" />
                    )}
                    <span className="flex-1 truncate">{file.name}</span>
                    <span className="text-xs text-muted-foreground">{Math.round(file.size / 1024)} KB</span>
                    <Download className="size-4 text-muted-foreground" />
                  </a>
                ))}
              </CardContent>
            </Card>
          )}
        </div>
      </div>
    </Page>
  );
}
