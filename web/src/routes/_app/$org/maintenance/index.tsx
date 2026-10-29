import { Link, createFileRoute, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { CalendarClock, MoreHorizontal, Pencil, Plus, Trash2 } from "lucide-react";
import { useState } from "react";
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
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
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
      inline: true,
    },
  );
  const checkName = new Map(checks.map((c) => [c.id, c.name]));
  const columns: Column<Schemas["Window"]>[] = [
    {
      id: "status",
      header: "Status",
      width: "w-28",
      cell: (window) => <WindowStatus window={window} />,
    },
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
      id: "actions",
      header: <span className="sr-only">Actions</span>,
      width: "w-10",
      cell: (window) => <WindowActions org={org} window={window} onRemove={() => remove.mutateAsync(window.id)} />,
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

function WindowActions({
  org,
  window,
  onRemove,
}: {
  org: string;
  window: Schemas["Window"];
  onRemove: () => Promise<unknown>;
}) {
  const navigate = useNavigate();
  const [removing, setRemoving] = useState(false);
  return (
    <>
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button variant="ghost" size="icon-sm" aria-label={`Actions for ${window.name}`} className={aboveRowLink}>
            <MoreHorizontal />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end">
          <DropdownMenuItem
            onSelect={() => void navigate({ to: "/$org/maintenance/$windowId", params: { org, windowId: window.id } })}
          >
            <Pencil /> Edit
          </DropdownMenuItem>
          <DropdownMenuSeparator />
          <DropdownMenuItem variant="destructive" onSelect={() => setRemoving(true)}>
            <Trash2 /> Remove window…
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <ConfirmDialog
        open={removing}
        onOpenChange={setRemoving}
        title={`Remove ${window.name}?`}
        description="Alerts resume for these checks at once if the window is active. This cannot be undone."
        action="Remove window"
        onConfirm={onRemove}
      />
    </>
  );
}
