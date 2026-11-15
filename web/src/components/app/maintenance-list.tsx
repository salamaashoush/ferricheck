import { Link, useNavigate } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { CalendarClock, Megaphone, MoreHorizontal, Pencil, Plus, Trash2 } from "lucide-react";
import { useState } from "react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { checksByIdQuery, keys, maintenanceQuery, orgQuery } from "#/api/queries";
import { AnnounceDialog } from "#/components/app/announce-maintenance";
import { ConfirmDialog } from "#/components/app/dialog";
import { DataTable, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { WindowStatus, describeScope, describeWhen } from "#/components/app/maintenance-form";
import { DeployBadge } from "#/components/app/managed-by-deploy";
import { Page, PageHeader, Section } from "#/components/app/page";
import { ProjectFilter, projectColumn, useProjectNames } from "#/components/app/scope";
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
import { Elapsed } from "#/components/app/time";

type Window = Schemas["MaintenanceWindow"];

/** Where a window is edited: its project's pages, or the organization's for an organization-wide one. */
function windowLink(org: string, window: Window) {
  return window.projectSlug
    ? ({
        to: "/$org/$project/maintenance/$windowId",
        params: { org, project: window.projectSlug, windowId: window.id },
      } as const)
    : ({ to: "/$org/maintenance/$windowId", params: { org, windowId: window.id } } as const);
}

/**
 * A project's windows with the organization's after them, inherited: they
 * cover the project too, read-only here and changed on the organization's
 * page. At organization level, the organization's own windows, then every
 * project's the caller reaches, narrowed by the Project facet.
 */
export function MaintenanceList({
  org,
  project,
  facet = [],
  onFacet,
}: {
  org: string;
  project: string | null;
  facet?: string[];
  onFacet?: (value: string[] | undefined) => void;
}) {
  const can = useRights(org);
  const names = useProjectNames(org);
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: windows } = useSuspenseQuery(maintenanceQuery(org, project, facet));
  const named = [...new Set(windows.flatMap((w) => w.checkIds))];
  const checks = useQuery({ ...checksByIdQuery(org, project ?? "", [], named), enabled: Boolean(project) });
  const mayEdit = project ? can.project(project, "alerts.edit") : can.org("alerts.edit");
  const remove = useAction(
    (window: Window) =>
      unwrap(
        project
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
  const own = project ? windows.filter((w) => w.projectId) : windows.filter((w) => !w.projectId);
  const inherited = project ? windows.filter((w) => !w.projectId) : [];
  const projects = project ? [] : windows.filter((w) => w.projectId);
  const columns = (editable: boolean): Column<Window>[] => [
    {
      id: "status",
      header: "Status",
      width: "w-28",
      cell: (window) => <WindowStatus window={window} />,
    },
    {
      id: "name",
      header: "Window",
      width: "w-72 max-w-72",
      cell: (window) => (
        <div className="flex min-w-0 items-center gap-2">
          <Link {...windowLink(org, window)} className={`min-w-0 truncate font-medium ${rowLink}`}>
            {window.name}
          </Link>
          {window.key && <DeployBadge deployKey={window.key} />}
        </div>
      ),
    },
    {
      id: "scope",
      header: "Covers",
      grow: true,
      hideBelow: "md",
      cell: (window) => (
        <Truncate className="text-muted-foreground">
          {describeScope(window, (id) => checkName.get(id) ?? "a deleted check")}
          {project && !window.projectId && ", in every project"}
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
      cell: (window) => <Elapsed from={window.startsAt} to={window.endsAt} />,
    },
    ...(editable
      ? [
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: "w-10",
            cell: (window: Window) => (
              <WindowActions
                org={org}
                announce={can.org("status_reports.post")}
                window={window}
                link={windowLink(org, window)}
                onRemove={() => remove.mutateAsync(window)}
              />
            ),
          } satisfies Column<Window>,
        ]
      : []),
  ];
  return (
    <Page>
      <PageHeader
        description={
          project
            ? "During a window checks keep running and recording, but nobody is alerted and the runs are marked."
            : "Windows here cover every project's checks. During one checks keep running and recording, but nobody is alerted and the runs are marked."
        }
        title="Maintenance"
        actions={
          mayEdit && (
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
        rows={own}
        rowKey={(window) => window.id}
        columns={columns(mayEdit)}
        empty={
          <EmptyState
            icon={CalendarClock}
            title={project ? "No windows of its own" : "No windows scheduled"}
            description={
              project && inherited.length > 0
                ? "Only the organization's windows below silence its checks. Schedule one before planned work, so a deploy does not page anyone."
                : "Schedule one before planned work, so a deploy does not page anyone."
            }
            action={
              mayEdit && (
                <Button asChild size="sm">
                  <Link {...newWindow}>Schedule window</Link>
                </Button>
              )
            }
          />
        }
      />
      {!project && (
        <Section
          id="projects"
          title="In projects"
          description="Each project's own windows, covering its checks alone. They change in their project."
          actions={onFacet && <ProjectFilter org={org} value={facet} onChange={onFacet} />}
        >
          <DataTable
            label="Project maintenance windows"
            rows={projects}
            rowKey={(window) => window.id}
            columns={[
              ...columns(false).slice(0, 2),
              projectColumn<Window>(org, names, (window) => window.projectSlug),
              ...columns(false).slice(2),
            ]}
            empty={
              <EmptyState
                variant="inline"
                title={facet.length > 0 ? "No windows in these projects" : "No project has a window of its own"}
              />
            }
          />
        </Section>
      )}
      {project && inherited.length > 0 && (
        <Section
          id="inherited"
          title={`From ${organization.name}`}
          description={
            <>
              Organization-wide windows silence every project, this one too. They change on the{" "}
              <Link to="/$org/maintenance" params={{ org }} className="text-link hover:underline">
                organization's maintenance page
              </Link>
              .
            </>
          }
        >
          <DataTable
            label="Organization-wide maintenance windows"
            rows={inherited}
            rowKey={(window) => window.id}
            columns={columns(false)}
          />
        </Section>
      )}
    </Page>
  );
}

function WindowActions({
  org,
  announce,
  window,
  link,
  onRemove,
}: {
  org: string;
  /** Whether the caller may tell readers of the organization's status pages. */
  announce: boolean;
  window: Window;
  link: ReturnType<typeof windowLink>;
  onRemove: () => Promise<unknown>;
}) {
  const navigate = useNavigate();
  const [removing, setRemoving] = useState(false);
  const [announcing, setAnnouncing] = useState(false);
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
          {announce && (
            <DropdownMenuItem onSelect={() => setAnnouncing(true)}>
              <Megaphone /> Announce on a status page…
            </DropdownMenuItem>
          )}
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
      {announce && <AnnounceDialog org={org} window={window} open={announcing} onOpenChange={setAnnouncing} />}
    </>
  );
}
