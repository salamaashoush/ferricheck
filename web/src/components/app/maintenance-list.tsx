import { Link, useNavigate } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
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
import { useAction } from "#/hooks/use-action";
import { useRights } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { duration } from "#/lib/format";

type Window = Schemas["Window"];

/** Where a window is edited: its project's pages, or the organization's for an organization-wide one. */
function windowLink(org: string, project: string | null, window: Window) {
  return project && window.projectId
    ? ({ to: "/$org/$project/maintenance/$windowId", params: { org, project, windowId: window.id } } as const)
    : ({ to: "/$org/maintenance/$windowId", params: { org, windowId: window.id } } as const);
}

/**
 * The organization's own windows, or a project's with the organization's
 * after them, which cover it too and are changed on the organization's page.
 */
export function MaintenanceList({ org, project }: { org: string; project: string | null }) {
  const can = useRights(org);
  const { data: windows } = useSuspenseQuery(maintenanceQuery(org, project));
  const checks = useQuery({ ...checksQuery(org, project ?? ""), enabled: Boolean(project) });
  const editable = (window: Window) =>
    window.projectId ? can.project(window.projectId, "alerts.edit") : can.org("alerts.edit");
  const mayCreate = project ? can.project(project, "alerts.edit") : can.org("alerts.edit");
  const remove = useAction(
    (window: Window) =>
      unwrap(
        project && window.projectId
          ? api.DELETE("/api/v1/orgs/{org}/projects/{project}/maintenance/{id}", {
              params: { path: { org, project, id: window.id } },
            })
          : api.DELETE("/api/v1/orgs/{org}/maintenance/{id}", { params: { path: { org, id: window.id } } }),
      ),
    {
      success: "Window removed",
      invalidates: [[...keys.org(org), "maintenance"]],
      inline: true,
    },
  );
  const checkName = new Map((checks.data ?? []).map((c) => [c.id, c.name]));
  const newWindow = project
    ? ({ to: "/$org/$project/maintenance/new", params: { org, project } } as const)
    : ({ to: "/$org/maintenance/new", params: { org } } as const);
  const columns: Column<Window>[] = [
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
        <Link {...windowLink(org, project, window)} className={`block truncate font-medium ${rowLink}`}>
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
          {project && !window.projectId && "Organization-wide: "}
          {describeScope(window, (id) => checkName.get(id) ?? "a check in another project")}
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
      cell: (window) =>
        editable(window) && (
          <WindowActions
            window={window}
            link={windowLink(org, project, window)}
            onRemove={() => remove.mutateAsync(window)}
          />
        ),
    },
  ];
  return (
    <Page>
      <PageHeader
        description={
          project
            ? "During a window checks keep running and recording, but nobody is alerted and the runs are marked. Organization-wide windows cover this project too."
            : "Windows here cover every project's checks. During one checks keep running and recording, but nobody is alerted and the runs are marked."
        }
        title={project ? "Maintenance" : "Org-wide maintenance"}
        actions={
          mayCreate && (
            <Button asChild>
              <Link {...newWindow}>
                <Plus /> Schedule window
              </Link>
            </Button>
          )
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
              mayCreate && (
                <Button asChild size="sm">
                  <Link {...newWindow}>Schedule window</Link>
                </Button>
              )
            }
          />
        }
      />
    </Page>
  );
}

function WindowActions({
  window,
  link,
  onRemove,
}: {
  window: Window;
  link: ReturnType<typeof windowLink>;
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
          <DropdownMenuItem onSelect={() => void navigate(link)}>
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
