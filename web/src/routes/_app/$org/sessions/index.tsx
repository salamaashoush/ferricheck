import { Link, createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { MonitorPlay } from "lucide-react";
import { browserSessionsQuery, locationNamesQuery } from "#/api/queries";
import { CodeBlock } from "#/components/app/code-block";
import { DataTable, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { Page, PageHeader, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { Badge } from "#/components/ui/badge";
import { OPEN, kindLabel, sessionTitle, startedBy } from "#/lib/browser-sessions";
import type { BrowserSession } from "#/lib/browser-sessions";

export const Route = createFileRoute("/_app/$org/sessions/")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(locationNamesQuery(params.org)),
  head: () => ({ meta: [{ title: "Sessions · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Sessions,
});

function Sessions() {
  const { org } = Route.useParams();
  const { data: locations } = useSuspenseQuery(locationNamesQuery(org));
  const sessions = useQuery({
    ...browserSessionsQuery(org),
    // Live events refresh this; polling covers a dropped event stream.
    refetchInterval: (query) => (query.state.data?.items.some((s) => OPEN.has(s.status)) ? 5000 : false),
  });
  const locationName = new Map(locations.map((l) => [l.id, l.name]));
  const all = sessions.data?.items;
  const open = all?.filter((session) => OPEN.has(session.status));
  const ended = all?.filter((session) => !OPEN.has(session.status));
  const table = (rows: BrowserSession[] | undefined, label: string, empty: ReactNode) => (
    <DataTable
      label={label}
      rows={rows}
      loading={sessions.isPending}
      error={sessions.error}
      onRetry={() => void sessions.refetch()}
      rowKey={(session) => session.id}
      columns={columns(org, locationName)}
      empty={empty}
    />
  );
  return (
    <Page>
      <PageHeader
        title="Sessions"
        description="Browsers kept on your runners for someone elsewhere to drive: recordings, remote browsers for CI and agents' browsers. Open one to watch it live, take control, or end it."
      />
      <Section id="open" title="Open">
        {table(
          open,
          "Open sessions",
          <EmptyState
            icon={MonitorPlay}
            title="No session is open"
            description="Record a check, run a suite with a remote browser, or let an agent open one through MCP."
          />,
        )}
      </Section>
      <Section
        id="start"
        title="Start one from CI"
        description="Prints a CDP URL a local suite connects to, and keeps the session while it runs."
      >
        <CodeBlock
          code={"ferricheck session open --kind cdp --location <slug>\nferridriver test --connect <url>"}
          label="Copy commands"
        />
      </Section>
      <Section id="recent" title="Recent">
        {table(
          ended,
          "Recent sessions",
          <EmptyState variant="inline" title="Nothing yet." description="Ended sessions are kept for 30 days." />,
        )}
      </Section>
    </Page>
  );
}

function columns(org: string, locationName: Map<string, string>): Column<BrowserSession>[] {
  return [
    {
      id: "session",
      header: "Session",
      grow: true,
      cell: (session) => (
        <Link to="/$org/sessions/$sessionId" params={{ org, sessionId: session.id }} className={`truncate ${rowLink}`}>
          {sessionTitle(session)}
        </Link>
      ),
    },
    {
      id: "kind",
      header: "Kind",
      width: "w-28",
      cell: (session) => <Badge variant="outline">{kindLabel(session)}</Badge>,
    },
    {
      id: "by",
      header: "Started by",
      hideBelow: "md",
      cell: (session) => <span className="truncate text-muted-foreground">{startedBy(session)}</span>,
    },
    {
      id: "location",
      header: "Location",
      hideBelow: "lg",
      cell: (session) => (
        <span className="text-muted-foreground">{locationName.get(session.locationId) ?? "Unknown"}</span>
      ),
    },
    {
      id: "status",
      header: "Status",
      width: "w-32",
      cell: (session) => <StatusBadge status={session.status} />,
    },
    {
      id: "started",
      header: "Started",
      align: "end",
      hideBelow: "sm",
      cell: (session) => <Timestamp iso={session.createdAt} className={`text-muted-foreground ${aboveRowLink}`} />,
    },
  ];
}
