import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useSuspenseQuery } from "@tanstack/react-query";
import { Megaphone, Plus } from "lucide-react";
import { z } from "zod";
import type { Schemas } from "#/api/client";
import { statusPageQuery, statusReportsQuery } from "#/api/queries";
import { DataTable, LoadMore, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { PanelSkeleton, PanelToolbar, tabTitle } from "#/components/app/detail-tabs";
import { EmptyState } from "#/components/app/empty-state";
import { FilterBar } from "#/components/app/filter-bar";
import { StatusBadge, statusLabel } from "#/components/app/status";
import { NewReportDialog, ReportLink } from "#/components/app/status-reports";
import { Timestamp } from "#/components/app/time";
import { SegmentedControl } from "#/components/app/toolbar";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";

const search = z.object({
  state: z.enum(["open", "closed", "all"]).default("open"),
  create: z.boolean().optional(),
});

export const Route = createFileRoute("/_app/$org/status-pages/$pageId/_detail/")({
  validateSearch: search,
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches) }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: ReportsTab,
});

type Report = Schemas["StatusReport"];

function ReportsTab() {
  const { org, pageId } = Route.useParams();
  const { state } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: page } = useSuspenseQuery(statusPageQuery(org, pageId));
  const post = useRights(org).org("status_reports.post");
  const [creating, setCreating] = useCreateDialog();
  const reports = useInfiniteQuery(statusReportsQuery(org, pageId, state === "all" ? undefined : state === "open"));
  const rows = reports.data?.pages.flatMap((result) => result.items);
  const create = post && (
    <Button onClick={() => setCreating(true)}>
      <Plus /> New status report
    </Button>
  );
  const columns: Column<Report>[] = [
    {
      id: "title",
      header: "Report",
      grow: true,
      cell: (report) => (
        <span className="flex min-w-0 flex-col">
          <ReportLink org={org} page={pageId} report={report.id} className={`truncate ${rowLink}`}>
            {report.title}
          </ReportLink>
          {report.incidents.length > 0 && (
            <Truncate className={`type-meta text-muted-foreground ${aboveRowLink}`}>
              {report.incidents.map((incident) => `INC-${incident.number}`).join(", ")}
            </Truncate>
          )}
        </span>
      ),
    },
    {
      id: "state",
      header: "State",
      width: "w-40",
      cell: (report) =>
        report.draft ? (
          <StatusBadge status="draft" label="Draft, not published" tone="warn" />
        ) : (
          <StatusBadge status={report.state} />
        ),
    },
    {
      id: "components",
      header: "Components",
      width: "w-64 max-w-64",
      hideBelow: "md",
      cell: (report) => (
        <Truncate className="text-muted-foreground">
          {report.components.map((c) => `${c.name} (${statusLabel(c.impact).toLowerCase()})`).join(", ")}
        </Truncate>
      ),
    },
    {
      id: "updated",
      header: "Updated",
      align: "end",
      width: "w-32",
      hideBelow: "sm",
      cell: (report) => <Timestamp iso={report.updatedAt} className="text-muted-foreground" />,
    },
  ];
  return (
    <>
      <PanelToolbar description="What your users read about each outage, update by update.">
        {rows && rows.length > 0 && create}
      </PanelToolbar>
      <FilterBar>
        <SegmentedControl
          label="State"
          value={state}
          onChange={(value) => void navigate({ search: (previous) => ({ ...previous, state: value }), replace: true })}
          items={[
            { value: "open", label: "Open", tone: "bad" },
            { value: "closed", label: "Resolved", tone: "ok" },
            { value: "all", label: "All" },
          ]}
        />
      </FilterBar>
      <DataTable
        label="Reports"
        rows={rows}
        rowKey={(report) => report.id}
        loading={reports.isPending}
        error={reports.error}
        onRetry={() => void reports.refetch()}
        columns={columns}
        footer={
          rows && (
            <LoadMore
              shown={rows.length}
              hasMore={!!reports.hasNextPage}
              loading={reports.isFetchingNextPage}
              onLoad={() => void reports.fetchNextPage()}
            />
          )
        }
        empty={
          <EmptyState
            icon={Megaphone}
            title={state === "open" ? "Nothing to tell your users" : "No reports"}
            description={
              post
                ? "Publish a report from an incident, or write one here for something no check caught."
                : "Members of the organization publish reports from incidents."
            }
            action={create}
          />
        }
      />
      {post && (
        <NewReportDialog
          org={org}
          page={page}
          open={creating}
          onOpenChange={setCreating}
          onCreated={(report) => {
            void navigate({
              to: "/$org/status-pages/$pageId/reports/$reportId",
              params: { org, pageId, reportId: report.id },
            });
          }}
        />
      )}
    </>
  );
}
