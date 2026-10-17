import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery } from "@tanstack/react-query";
import { CircleCheck } from "lucide-react";
import { z } from "zod";
import { incidentsQuery } from "#/api/queries";
import type { Schemas } from "#/api/client";
import { DataTable, LoadMore, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { Page, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { KindIcon, StatusBadge } from "#/components/app/status";
import type { CheckKind } from "#/components/app/status";
import { Elapsed, Timestamp } from "#/components/app/time";
import { SegmentedControl, Toolbar } from "#/components/app/toolbar";

export const Route = createFileRoute("/_app/$org/incidents/")({
  validateSearch: z.object({ status: z.enum(["open", "resolved", "all"]).default("open") }),
  head: () => ({ meta: [{ title: "Incidents · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Incidents,
});

type Incident = Schemas["Incident"];

function columns(org: string): Column<Incident>[] {
  return [
    { id: "status", header: "Status", width: "w-32", cell: (i) => <StatusBadge status={i.status} /> },
    {
      id: "incident",
      header: "Incident",
      className: "max-w-0 w-full",
      cell: (i) => (
        <div className="flex min-w-0 items-center gap-2">
          <KindIcon kind={i.checkKind as CheckKind} className="shrink-0" />
          <Link to="/$org/incidents/$incidentId" params={{ org, incidentId: i.id }} className={`shrink-0 ${rowLink}`}>
            {i.checkName}
          </Link>
          <span className="hidden truncate text-muted-foreground md:inline">{i.cause ?? i.title}</span>
        </div>
      ),
    },
    {
      id: "opened",
      header: "Opened",
      align: "end",
      hideBelow: "sm",
      cell: (i) => <Timestamp iso={i.openedAt} className={`text-muted-foreground ${aboveRowLink}`} />,
    },
    { id: "duration", header: "Duration", align: "end", cell: (i) => <Elapsed from={i.openedAt} to={i.resolvedAt} /> },
    {
      id: "owner",
      header: "Acknowledged by",
      hideBelow: "lg",
      cell: (i) => <span className="text-muted-foreground">{i.acknowledgedBy ?? ""}</span>,
    },
  ];
}

function Incidents() {
  const { org } = Route.useParams();
  const { status } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const incidents = useInfiniteQuery(incidentsQuery(org, status === "all" ? undefined : status));
  const items = incidents.data?.pages.flatMap((page) => page.items);
  return (
    <Page>
      <PageHeader
        title="Incidents"
        description="Opened when a check crosses its failure threshold, resolved when it recovers."
      />
      <Toolbar>
        <SegmentedControl
          label="Status"
          value={status}
          onChange={(value) => navigate({ search: { status: value }, replace: true })}
          items={[
            { value: "open", label: "Open", tone: "bad" },
            { value: "resolved", label: "Resolved", tone: "ok" },
            { value: "all", label: "All" },
          ]}
        />
      </Toolbar>
      <DataTable
        label="Incidents"
        rows={items}
        rowKey={(i) => i.id}
        loading={incidents.isPending}
        error={incidents.error}
        onRetry={() => void incidents.refetch()}
        columns={columns(org)}
        footer={
          items && (
            <LoadMore
              shown={items.length}
              hasMore={!!incidents.hasNextPage}
              loading={incidents.isFetchingNextPage}
              onLoad={() => void incidents.fetchNextPage()}
            />
          )
        }
        empty={
          <EmptyState
            icon={CircleCheck}
            title={status === "open" ? "All clear" : "No incidents"}
            description={
              status === "open"
                ? "Nothing is failing right now. Incidents open when a check keeps failing."
                : "Nothing has failed long enough to open an incident."
            }
          />
        }
      />
    </Page>
  );
}
