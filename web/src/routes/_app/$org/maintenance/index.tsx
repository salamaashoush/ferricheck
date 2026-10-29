import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { CalendarClock, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { checksQuery, keys, maintenanceQuery } from "#/api/queries";
import { ConfirmDialog } from "#/components/app/dialog";
import { DataTable, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { WindowStatus, describeScope, describeWhen } from "#/components/app/maintenance-form";
import { Page, PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { duration } from "#/lib/format";

export const Route = createFileRoute("/_app/$org/maintenance/")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(maintenanceQuery(params.org)),
      context.queryClient.ensureQueryData(checksQuery(params.org)),
    ]),
  head: () => ({ meta: [{ title: "Maintenance · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Maintenance,
});

function Maintenance() {
  const { org } = Route.useParams();
  const { data: windows } = useSuspenseQuery(maintenanceQuery(org));
  const { data: checks } = useSuspenseQuery(checksQuery(org));
  const remove = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/maintenance/{id}", { params: { path: { org, id } } })),
    {
      success: "Window removed",
      invalidates: [[...keys.org(org), "maintenance"]],
    },
  );
  const checkName = new Map(checks.map((c) => [c.id, c.name]));
  const columns: Column<Schemas["Window"]>[] = [
    {
      id: "name",
      header: "Window",
      width: "w-64 max-w-64",
      cell: (window) => (
        <Link
          to="/$org/maintenance/$windowId"
          params={{ org, windowId: window.id }}
          className={`block truncate font-medium ${rowLink}`}
        >
          {window.name}
        </Link>
      ),
    },
    {
      id: "scope",
      header: "Covers",
      grow: true,
      hideBelow: "md",
      cell: (window) => (
        <Truncate className="text-muted-foreground">
          {describeScope(window, (id) => checkName.get(id) ?? "Deleted check")}
        </Truncate>
      ),
    },
    {
      id: "status",
      header: "Status",
      width: "w-28",
      cell: (window) => <WindowStatus window={window} />,
    },
    {
      id: "when",
      header: "When",
      hideBelow: "md",
      cell: (window) => <span className="text-muted-foreground tabular-nums">{describeWhen(window)}</span>,
    },
    {
      id: "length",
      header: "Length",
      align: "end",
      hideBelow: "sm",
      cell: (window) => duration(window.startsAt, window.endsAt),
    },
    {
      id: "remove",
      header: <span className="sr-only">Remove</span>,
      width: "w-10",
      cell: (window) => (
        <ConfirmDialog
          title={`Remove ${window.name}?`}
          description="Alerts resume for these checks at once if the window is active."
          action="Remove window"
          onConfirm={() => remove.mutate(window.id)}
        >
          <Button variant="ghost" size="icon-sm" aria-label={`Remove ${window.name}`} className={aboveRowLink}>
            <Trash2 />
          </Button>
        </ConfirmDialog>
      ),
    },
  ];
  return (
    <Page>
      <PageHeader
        title="Maintenance"
        description="During a window checks keep running and recording, but nobody is alerted and the runs are marked."
        actions={
          <Button asChild>
            <Link to="/$org/maintenance/new" params={{ org }}>
              <Plus /> Schedule window
            </Link>
          </Button>
        }
      />
      <DataTable
        label="Maintenance windows"
        rows={windows}
        rowKey={(window) => window.id}
        columns={columns}
        empty={
          <EmptyState
            icon={CalendarClock}
            title="No windows scheduled"
            description="Schedule one before planned work, so a deploy does not page anyone."
            action={
              <Button asChild size="sm">
                <Link to="/$org/maintenance/new" params={{ org }}>
                  Schedule window
                </Link>
              </Button>
            }
          />
        }
      />
    </Page>
  );
}
