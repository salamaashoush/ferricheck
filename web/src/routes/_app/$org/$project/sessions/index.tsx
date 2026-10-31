import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useSuspenseQuery } from "@tanstack/react-query";
import { MonitorPlay } from "lucide-react";
import { z } from "zod";
import { browserSessionsQuery, locationNamesQuery } from "#/api/queries";
import { CopyButton } from "#/components/app/code-block";
import { DataTable, LoadMore, TableNote, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FilterBar } from "#/components/app/filter-bar";
import { Page, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { StatusBadge } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { SegmentedControl } from "#/components/app/toolbar";
import { Badge } from "#/components/ui/badge";
import { OPEN, kindLabel, sessionTitle, startedBy } from "#/lib/browser-sessions";
import type { BrowserSession } from "#/lib/browser-sessions";

export const Route = createFileRoute("/_app/$org/$project/sessions/")({
  validateSearch: z.object({ status: z.enum(["open", "all"]).optional().catch(undefined) }),
  loader: ({ context, params }) => context.queryClient.ensureQueryData(locationNamesQuery(params.org)),
  head: () => ({ meta: [{ title: "Sessions · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Sessions,
});

const OPEN_COMMAND = "ferricheck session open --kind cdp --location <slug>";

function Sessions() {
  const { org, project } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const status = search.status ?? "all";
  const { data: locations } = useSuspenseQuery(locationNamesQuery(org));
  const sessions = useInfiniteQuery({
    ...browserSessionsQuery(org, project, status === "open"),
    // Live events refresh this; polling covers a dropped event stream.
    refetchInterval: (query) =>
      query.state.data?.pages.some((page) => page.items.some((s) => OPEN.has(s.status))) ? 5000 : false,
  });
  const locationName = new Map(locations.map((l) => [l.id, l.name]));
  const rows = sessions.data?.pages.flatMap((page) => page.items);
  return (
    <Page>
      <PageHeader
        title="Sessions"
        description="Browsers kept on your runners for someone elsewhere to drive: recordings, remote browsers for CI and agents' browsers. Open one to watch it live, take control, or end it."
      />
      <FilterBar>
        <SegmentedControl
          label="Status"
          value={status}
          onChange={(value) =>
            void navigate({ search: { status: value === "all" ? undefined : value }, replace: true })
          }
          items={[
            { value: "all", label: "All" },
            { value: "open", label: "Open", tone: "info" },
          ]}
        />
      </FilterBar>
      <DataTable
        label="Sessions"
        rows={rows}
        loading={sessions.isPending}
        error={sessions.error}
        onRetry={() => void sessions.refetch()}
        rowKey={(session) => session.id}
        columns={columns(org, locationName)}
        footer={
          rows && (
            <>
              <LoadMore
                shown={rows.length}
                hasMore={!!sessions.hasNextPage}
                loading={sessions.isFetchingNextPage}
                onLoad={() => void sessions.fetchNextPage()}
              />
              <TableNote>
                <span className="flex min-w-0 items-center gap-2">
                  Start one from CI with
                  <code className="truncate font-mono text-muted-foreground">{OPEN_COMMAND}</code>
                  <CopyButton value={OPEN_COMMAND} label="Copy command" />
                </span>
                <span className="ml-auto hidden shrink-0 pl-4 md:inline">Ended sessions are kept for 30 days.</span>
              </TableNote>
            </>
          )
        }
        empty={
          <EmptyState
            icon={MonitorPlay}
            title={status === "open" ? "No session is open" : "No sessions yet"}
            description="Record a check, run a suite with a remote browser, or let an agent open one through MCP."
          />
        }
      />
    </Page>
  );
}

function columns(org: string, locationName: Map<string, string>): Column<BrowserSession>[] {
  return [
    {
      id: "status",
      header: "Status",
      width: "w-32",
      cell: (session) => <StatusBadge status={session.status} />,
    },
    {
      id: "session",
      header: "Session",
      grow: true,
      cell: (session) => (
        <Link
          to="/$org/$project/sessions/$sessionId"
          params={{ org, project: session.projectSlug, sessionId: session.id }}
          className={`truncate ${rowLink}`}
        >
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
      id: "started",
      header: "Started",
      align: "end",
      hideBelow: "sm",
      cell: (session) => <Timestamp iso={session.createdAt} className={`text-muted-foreground ${aboveRowLink}`} />,
    },
  ];
}
