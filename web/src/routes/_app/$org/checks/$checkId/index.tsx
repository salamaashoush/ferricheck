import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { BellOff, CircleAlert, Copy, Pencil, Zap } from "lucide-react";
import { toast } from "sonner";
import { z } from "zod";
import { checkQuery, checkRunsQuery, checkStatsQuery, locationsQuery, vitalsQuery } from "#/api/queries";
import type { Check } from "#/api/queries";
import { CheckMenu, useCheckActions } from "#/components/app/check-actions";
import { LatencyChart, RunsChart, VitalsChart } from "#/components/app/charts";
import { Page, PageHeader } from "#/components/app/page";
import { KindIcon, StatusDot, kindLabel } from "#/components/app/status";
import { Alert, AlertDescription, AlertTitle } from "#/components/ui/alert";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { Skeleton } from "#/components/ui/skeleton";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "#/components/ui/table";
import { RunsTable } from "#/components/app/runs-table";
import { ToggleGroup, ToggleGroupItem } from "#/components/ui/toggle-group";
import { ago, count, interval, ms, percent, when } from "#/lib/format";

const WINDOWS = ["24h", "7d", "30d", "90d"] as const;

export const Route = createFileRoute("/_app/$org/checks/$checkId/")({
  validateSearch: z.object({
    window: z.enum(WINDOWS).default("24h"),
    runs: z.enum(["all", "failures"]).default("all"),
  }),
  loaderDeps: ({ search }) => ({ window: search.window }),
  loader: ({ context, params, deps }) =>
    Promise.all([
      context.queryClient.ensureQueryData(checkQuery(params.org, params.checkId)),
      context.queryClient.ensureQueryData(locationsQuery(params.org)),
      context.queryClient.prefetchQuery(checkStatsQuery(params.org, params.checkId, deps.window)),
    ]),
  head: () => ({ meta: [{ title: "Check · ferricheck" }] }),
  component: CheckDetail,
});

function Summary({ check }: { check: Check }) {
  switch (check.kind) {
    case "http":
      return (
        <div className="flex flex-col gap-2 text-sm">
          <div className="flex items-center gap-2 font-mono text-xs">
            <Badge variant="secondary">{check.config.method ?? "GET"}</Badge>
            <span className="truncate">{check.config.url}</span>
          </div>
          <ul className="list-inside list-disc text-muted-foreground">
            {(check.config.assertions ?? []).map((a, i) => (
              <li key={i}>
                {a.source.replaceAll("_", " ")} {a.property && <code>{a.property}</code>}{" "}
                {a.comparison.replaceAll("_", " ")} {a.target && <code>{a.target}</code>}
              </li>
            ))}
          </ul>
        </div>
      );
    case "tcp":
      return (
        <p className="font-mono text-sm">
          {check.config.host}:{check.config.port}
        </p>
      );
    case "browser":
      return (
        <pre className="max-h-72 overflow-auto rounded-md bg-muted p-3 font-mono text-xs leading-relaxed">
          {check.config.script}
        </pre>
      );
    case "performance":
      return (
        <div className="flex flex-col gap-2 text-sm">
          <div className="flex items-center gap-2 font-mono text-xs">
            <Badge variant="secondary" className="capitalize">
              {check.config.device ?? "desktop"}
            </Badge>
            <span className="truncate">{check.config.url}</span>
          </div>
          <ul className="list-inside list-disc text-muted-foreground">
            {(check.config.budgets ?? []).map((budget, i) => (
              <li key={i}>
                {budget.metric.replace("_", " ").toUpperCase()} at most {budget.max}
              </li>
            ))}
          </ul>
        </div>
      );
    case "heartbeat":
      return <HeartbeatInfo check={check} />;
  }
}

function HeartbeatInfo({ check }: { check: Check }) {
  if (check.kind !== "heartbeat" || !check.pingUrl) return null;
  const curl = `curl -fsS --retry 3 ${check.pingUrl}`;
  return (
    <div className="flex flex-col gap-2 text-sm">
      <p className="text-muted-foreground">
        Expected every {interval(check.config.periodSeconds)}, with {check.config.graceSeconds ?? 0} seconds grace. Ping
        this URL when your job succeeds, or <code>/fail</code> after it when it fails.
      </p>
      <div className="flex items-center gap-2 rounded-md bg-muted p-2 font-mono text-xs">
        <span className="flex-1 truncate">{curl}</span>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label="Copy"
          onClick={() => void navigator.clipboard.writeText(curl).then(() => toast.success("Copied"))}
        >
          <Copy />
        </Button>
      </div>
    </div>
  );
}

function CheckDetail() {
  const { org, checkId } = Route.useParams();
  const { window, runs: runFilter } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: check } = useSuspenseQuery(checkQuery(org, checkId));
  const { data: locations } = useSuspenseQuery(locationsQuery(org));
  const stats = useQuery(checkStatsQuery(org, checkId, window));
  const vitals = useQuery({ ...vitalsQuery(org, checkId, window), enabled: check.kind === "performance" });
  const runs = useInfiniteQuery(checkRunsQuery(org, checkId, runFilter === "failures" ? "failures" : undefined));
  const { runNow } = useCheckActions(org, check);
  const locationName = new Map(locations.map((l) => [l.id, l.name]));
  const muted = check.mutedUntil && new Date(check.mutedUntil) > new Date();
  const daily = window === "30d" || window === "90d";
  const perLocation = new Map((stats.data?.locations ?? []).map((l) => [l.locationId, l]));

  return (
    <Page>
      <PageHeader
        title={
          <span className="flex items-center gap-3">
            <StatusDot status={check.status} />
            {check.name}
          </span>
        }
        description={
          <span className="flex flex-wrap items-center gap-2">
            <KindIcon kind={check.kind} className="size-3.5" /> {kindLabel(check.kind)}
            {check.kind !== "heartbeat" && <span>· {interval(check.intervalSeconds)}</span>}
            {check.tags.map((tag) => (
              <Badge key={tag} variant="secondary">
                {tag}
              </Badge>
            ))}
          </span>
        }
        actions={
          <>
            {check.kind !== "heartbeat" && (
              <Button variant="outline" onClick={() => runNow.mutate(undefined)} disabled={runNow.isPending}>
                <Zap /> Run now
              </Button>
            )}
            <Button variant="outline" asChild>
              <Link to="/$org/checks/$checkId/edit" params={{ org, checkId }}>
                <Pencil /> Edit
              </Link>
            </Button>
            <CheckMenu
              org={org}
              check={check}
              onDeleted={() => void navigate({ to: "/$org/checks", params: { org } })}
            />
          </>
        }
      />

      <div className="flex flex-col gap-4">
        {check.openIncident && (
          <Alert variant="destructive">
            <CircleAlert />
            <AlertTitle>Incident open</AlertTitle>
            <AlertDescription>
              <Link
                to="/$org/incidents/$incidentId"
                params={{ org, incidentId: check.openIncident }}
                className="underline"
              >
                See what failed and who is on it
              </Link>
            </AlertDescription>
          </Alert>
        )}
        {muted && (
          <Alert>
            <BellOff />
            <AlertTitle>Alerts muted until {when(check.mutedUntil)}</AlertTitle>
            <AlertDescription>The check keeps running; nobody is notified.</AlertDescription>
          </Alert>
        )}

        <div className="flex items-center justify-between">
          <h2 className="text-lg font-medium">Performance</h2>
          <ToggleGroup
            type="single"
            variant="outline"
            size="sm"
            value={window}
            onValueChange={(value) =>
              value &&
              navigate({
                search: (prev) => ({ ...prev, window: value as typeof window }),
                replace: true,
              })
            }
          >
            {WINDOWS.map((w) => (
              <ToggleGroupItem key={w} value={w} className="px-3">
                {w}
              </ToggleGroupItem>
            ))}
          </ToggleGroup>
        </div>
        <div className="grid grid-cols-2 gap-4 md:grid-cols-4">
          {[
            ["Uptime", percent(stats.data?.total.uptime)],
            ["p50", ms(stats.data?.total.p50Ms)],
            ["p95", ms(stats.data?.total.p95Ms)],
            ["Runs", stats.data ? `${count(stats.data.total.runs)} · ${count(stats.data.total.failures)} failed` : "—"],
          ].map(([label, value]) => (
            <Card key={label} className="gap-1 py-4">
              <CardHeader className="px-4">
                <CardDescription>{label}</CardDescription>
                <CardTitle className="text-xl tabular-nums">
                  {stats.isPending ? <Skeleton className="h-7 w-20" /> : value}
                </CardTitle>
              </CardHeader>
            </Card>
          ))}
        </div>
        <div className="grid gap-4 lg:grid-cols-2">
          <Card>
            <CardHeader>
              <CardTitle className="text-base">Runs</CardTitle>
            </CardHeader>
            <CardContent>
              {stats.data ? <RunsChart series={stats.data.series} daily={daily} /> : <Skeleton className="h-48" />}
            </CardContent>
          </Card>
          <Card>
            <CardHeader>
              <CardTitle className="text-base">Response time</CardTitle>
            </CardHeader>
            <CardContent>
              {stats.data ? <LatencyChart series={stats.data.series} daily={daily} /> : <Skeleton className="h-48" />}
            </CardContent>
          </Card>
        </div>

        {check.kind === "performance" && (
          <Card>
            <CardHeader>
              <CardTitle className="text-base">Paint timings</CardTitle>
              <CardDescription>
                Largest and first contentful paint per run; the dashed line is the 2.5 s LCP target.
              </CardDescription>
            </CardHeader>
            <CardContent>
              {vitals.data ? <VitalsChart points={vitals.data} /> : <Skeleton className="h-48" />}
            </CardContent>
          </Card>
        )}

        <div className="grid gap-4 lg:grid-cols-[1fr_1fr]">
          <Card>
            <CardHeader>
              <CardTitle className="text-base">Definition</CardTitle>
            </CardHeader>
            <CardContent>
              <Summary check={check} />
            </CardContent>
          </Card>
          {check.kind !== "heartbeat" && (
            <Card>
              <CardHeader>
                <CardTitle className="text-base">Locations</CardTitle>
              </CardHeader>
              <CardContent>
                <Table>
                  <TableHeader>
                    <TableRow>
                      <TableHead>Location</TableHead>
                      <TableHead>Last run</TableHead>
                      <TableHead className="text-right">Uptime</TableHead>
                      <TableHead className="text-right">p95</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {check.locations.map((id) => {
                      const state = check.states.find((s) => s.locationId === id);
                      const stat = perLocation.get(id);
                      return (
                        <TableRow key={id}>
                          <TableCell className="flex items-center gap-2">
                            <StatusDot status={state?.status ?? "pending"} />
                            {locationName.get(id) ?? "Unknown"}
                          </TableCell>
                          <TableCell className="text-muted-foreground">
                            {state ? ago(state.lastRunAt) : "pending"}
                          </TableCell>
                          <TableCell className="text-right tabular-nums">{percent(stat?.uptime)}</TableCell>
                          <TableCell className="text-right tabular-nums">{ms(stat?.p95Ms)}</TableCell>
                        </TableRow>
                      );
                    })}
                  </TableBody>
                </Table>
              </CardContent>
            </Card>
          )}
        </div>

        <Card>
          <CardHeader className="flex flex-row items-center justify-between">
            <CardTitle className="text-base">Recent runs</CardTitle>
            <ToggleGroup
              type="single"
              variant="outline"
              size="sm"
              value={runFilter}
              onValueChange={(value) =>
                value &&
                navigate({
                  search: (prev) => ({ ...prev, runs: value as "all" | "failures" }),
                  replace: true,
                })
              }
            >
              <ToggleGroupItem value="all" className="px-3">
                All
              </ToggleGroupItem>
              <ToggleGroupItem value="failures" className="px-3">
                Failures
              </ToggleGroupItem>
            </ToggleGroup>
          </CardHeader>
          <CardContent>
            <RunsTable
              org={org}
              runs={runs.data?.pages.flatMap((page) => page.items) ?? []}
              locationName={locationName}
              loading={runs.isPending}
            />
            {runs.hasNextPage && (
              <Button
                variant="ghost"
                className="mt-2 w-full"
                onClick={() => void runs.fetchNextPage()}
                disabled={runs.isFetchingNextPage}
              >
                Load more
              </Button>
            )}
          </CardContent>
        </Card>
      </div>
    </Page>
  );
}
