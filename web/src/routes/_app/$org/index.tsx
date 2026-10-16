import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { CircleAlert, Plus, Sparkles } from "lucide-react";
import { checksQuery, locationsQuery, overviewQuery, projectsQuery } from "#/api/queries";
import { RunsChart } from "#/components/app/charts";
import { QuickStart } from "#/components/app/quick-start";
import { Page, PageHeader } from "#/components/app/page";
import { KindIcon, StatusBadge, StatusDot } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "#/components/ui/card";
import { Empty, EmptyContent, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle } from "#/components/ui/empty";
import { ago, count, ms, percent } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(overviewQuery(params.org)),
      context.queryClient.ensureQueryData(checksQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(locationsQuery(params.org)),
    ]),
  head: () => ({ meta: [{ title: "Overview · ferricheck" }] }),
  component: Overview,
});

function Stat({ label, value, hint, tone }: { label: string; value: string; hint?: string; tone?: "bad" | "ok" }) {
  return (
    <Card className="gap-1 py-4">
      <CardHeader className="px-4">
        <CardDescription>{label}</CardDescription>
        <CardTitle
          className={`text-2xl tabular-nums ${tone === "bad" ? "text-destructive" : tone === "ok" ? "text-success" : ""}`}
        >
          {value}
        </CardTitle>
      </CardHeader>
      {hint && <CardContent className="px-4 text-xs text-muted-foreground">{hint}</CardContent>}
    </Card>
  );
}

function Overview() {
  const { org } = Route.useParams();
  const { data: overview } = useSuspenseQuery(overviewQuery(org));
  const { data: checks } = useSuspenseQuery(checksQuery(org));
  const failing = checks.filter((check) => check.status === "failing" || check.status === "degraded");

  if (checks.length === 0) {
    return (
      <Page>
        <Empty className="mt-16 border">
          <EmptyHeader>
            <EmptyMedia variant="icon">
              <Plus />
            </EmptyMedia>
            <EmptyTitle>Monitor your first site</EmptyTitle>
            <EmptyDescription>
              Paste an address to watch it every five minutes. For more, build a check by hand or describe a user
              journey and let AI write a browser check for it.
            </EmptyDescription>
          </EmptyHeader>
          <EmptyContent>
            <QuickStart org={org} />
          </EmptyContent>
          <EmptyContent className="flex-row justify-center gap-2">
            <Button variant="outline" asChild>
              <Link to="/$org/checks/new" params={{ org }}>
                <Plus /> New check
              </Link>
            </Button>
            <Button variant="outline" asChild>
              <Link to="/$org/drafts" params={{ org }}>
                <Sparkles /> Write one with AI
              </Link>
            </Button>
          </EmptyContent>
        </Empty>
      </Page>
    );
  }

  const { checks: counts, last24h, last7d } = overview;
  return (
    <Page>
      <PageHeader
        title="Overview"
        description={`${count(counts.total)} checks across your organization`}
        actions={
          <Button asChild>
            <Link to="/$org/checks/new" params={{ org }}>
              <Plus /> New check
            </Link>
          </Button>
        }
      />
      <div className="grid grid-cols-2 gap-4 lg:grid-cols-4">
        <Stat
          label="Failing checks"
          value={`${counts.failing}`}
          hint={`${counts.passing} passing · ${counts.degraded} degraded · ${counts.paused} paused`}
          tone={counts.failing > 0 ? "bad" : "ok"}
        />
        <Stat
          label="Open incidents"
          value={`${overview.openIncidents}`}
          tone={overview.openIncidents > 0 ? "bad" : undefined}
        />
        <Stat label="Uptime, 24 hours" value={percent(last24h.uptime)} hint={`${percent(last7d.uptime)} over 7 days`} />
        <Stat label="p95 response, 24 hours" value={ms(last24h.p95Ms)} hint={`${count(last24h.runs)} runs`} />
      </div>
      <div className="mt-4 grid gap-4 lg:grid-cols-3">
        <Card className="lg:col-span-2">
          <CardHeader>
            <CardTitle>Runs, last 24 hours</CardTitle>
            <CardDescription>Every check, every location, by hour.</CardDescription>
          </CardHeader>
          <CardContent>
            <RunsChart series={overview.series} />
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>Needs attention</CardTitle>
            <CardDescription>
              {failing.length === 0 ? "Everything is passing." : `${failing.length} checks`}
            </CardDescription>
          </CardHeader>
          <CardContent className="flex flex-col gap-1">
            {failing.slice(0, 8).map((check) => (
              <Link
                key={check.id}
                to="/$org/checks/$checkId"
                params={{ org, checkId: check.id }}
                className="flex items-center gap-3 rounded-md px-2 py-1.5 text-sm hover:bg-muted"
              >
                <StatusDot status={check.status} />
                <KindIcon kind={check.kind} />
                <span className="truncate">{check.name}</span>
              </Link>
            ))}
          </CardContent>
        </Card>
      </div>
      <Card className="mt-4">
        <CardHeader>
          <CardTitle>Recent incidents</CardTitle>
        </CardHeader>
        <CardContent className="flex flex-col divide-y">
          {overview.recentIncidents.length === 0 && (
            <p className="py-6 text-center text-sm text-muted-foreground">No incidents yet.</p>
          )}
          {overview.recentIncidents.map((incident) => (
            <Link
              key={incident.id}
              to="/$org/incidents/$incidentId"
              params={{ org, incidentId: incident.id }}
              className="flex items-center gap-3 py-3 text-sm hover:bg-muted/50"
            >
              <CircleAlert className="size-4 text-muted-foreground" />
              <span className="min-w-0 flex-1 truncate">{incident.title}</span>
              <StatusBadge status={incident.status} />
              <span className="w-28 text-right text-muted-foreground">{ago(incident.openedAt)}</span>
            </Link>
          ))}
        </CardContent>
      </Card>
    </Page>
  );
}
