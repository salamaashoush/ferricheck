import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { CalendarClock, Megaphone, Plus } from "lucide-react";
import { z } from "zod";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { announcementsQuery, keys, statusComponentsQuery, statusPageQuery, statusReportsQuery } from "#/api/queries";
import { AnnounceDialog } from "#/components/app/announce-maintenance";
import { ConfirmDialog } from "#/components/app/dialog";
import { Section } from "#/components/app/page";
import { useAction } from "#/hooks/use-action";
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
  const [announcing, setAnnouncing] = useState(false);
  const create = post && (
    <Button onClick={() => setCreating(true)}>
      <Plus /> New status report
    </Button>
  );
  const announce = post && (
    <Button variant="outline" onClick={() => setAnnouncing(true)}>
      <CalendarClock /> Announce maintenance
    </Button>
  );
  const columns: Column<Report>[] = [
    {
      id: "title",
      header: "Report",
      grow: true,
      cell: (report) => (
        <ReportLink org={org} page={pageId} report={report.id} className={`truncate ${rowLink}`}>
          {report.title}
        </ReportLink>
      ),
    },
    {
      id: "incidents",
      header: "Incidents",
      width: "w-32 max-w-32",
      hideBelow: "lg",
      cell: (report) => (
        <Truncate className="text-muted-foreground tabular-nums">
          {report.incidents.map((incident) => `INC-${incident.number}`).join(", ")}
        </Truncate>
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
      <PanelToolbar description="What your users read about each outage and maintenance, update by update.">
        {announce}
        {rows && rows.length > 0 && create}
      </PanelToolbar>
      <Announcements org={org} page={pageId} edit={post} />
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
      {post && <AnnounceDialog org={org} page={page} open={announcing} onOpenChange={setAnnouncing} />}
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

type Announcement = Schemas["Announcement"];

/** The maintenance windows announced on the page, each with the occurrence it tells now. */
function Announcements({ org, page, edit }: { org: string; page: string; edit: boolean }) {
  const announcements = useQuery(announcementsQuery(org, page));
  const components = useQuery(statusComponentsQuery(org, page));
  const [stopping, setStopping] = useState<Announcement>();
  const stop = useAction(
    (announcement: Announcement) =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/status-pages/{id}/announcements/{announcement}", {
          params: { path: { org, id: page, announcement: announcement.id } },
        }),
      ),
    { success: (_, a) => `Stopped announcing ${a.title}`, invalidates: [[...keys.org(org), "status-pages"]] },
  );
  const rows = announcements.data ?? [];
  if (rows.length === 0) return null;
  const names = new Map((components.data ?? []).map((c) => [c.id, c.name]));
  const columns: Column<Announcement>[] = [
    {
      id: "title",
      header: "Maintenance",
      grow: true,
      cell: (a) =>
        a.reportId ? (
          <ReportLink org={org} page={page} report={a.reportId} className={`truncate ${rowLink}`}>
            {a.title}
          </ReportLink>
        ) : (
          <Truncate className="font-medium">{a.title}</Truncate>
        ),
    },
    {
      id: "window",
      header: "Window",
      width: "w-48 max-w-48",
      hideBelow: "lg",
      cell: (a) => <Truncate className="text-muted-foreground">{a.windowName ?? "Removed"}</Truncate>,
    },
    {
      id: "next",
      header: "Runs",
      width: "w-56",
      hideBelow: "sm",
      cell: (a) =>
        a.startsAt ? (
          <span className="text-muted-foreground">
            <Timestamp iso={a.startsAt} absolute />
          </span>
        ) : (
          <span className="text-faint">—</span>
        ),
    },
    {
      id: "components",
      header: "Components",
      width: "w-56 max-w-56",
      hideBelow: "md",
      cell: (a) => (
        <Truncate className="text-muted-foreground">
          {a.componentIds
            .map((id) => names.get(id) ?? "")
            .filter(Boolean)
            .join(", ") || "None"}
        </Truncate>
      ),
    },
    ...(edit
      ? [
          {
            id: "stop",
            header: <span className="sr-only">Actions</span>,
            align: "end",
            width: "w-36",
            cell: (a: Announcement) => (
              <Button variant="ghost" size="sm" className={aboveRowLink} onClick={() => setStopping(a)}>
                Stop announcing
              </Button>
            ),
          } satisfies Column<Announcement>,
        ]
      : []),
  ];
  return (
    <Section id="announced" title="Announced maintenance">
      <DataTable label="Announced maintenance" rows={rows} rowKey={(a) => a.id} columns={columns} />
      <ConfirmDialog
        open={Boolean(stopping)}
        onOpenChange={(open) => !open && setStopping(undefined)}
        title={`Stop announcing ${stopping?.title ?? ""}?`}
        description="The occurrence the page tells now is marked cancelled, and later ones are not announced. The window keeps silencing alerts."
        action="Stop announcing"
        onConfirm={() => (stopping ? stop.mutateAsync(stopping) : undefined)}
      />
    </Section>
  );
}
