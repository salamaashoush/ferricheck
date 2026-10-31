import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { cn } from "cn";
import { projectLocationsQuery, projectsQuery } from "#/api/queries";
import type { Location } from "#/api/queries";
import { DataTable, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { LocationStatus, plural } from "#/components/app/locations";
import { PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/$project/settings/locations")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(projectLocationsQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
    ]),
  staticData: { crumb: "Locations" },
  head: () => ({ meta: [{ title: "Locations · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: ProjectLocations,
});

/** A limited location as this project reads it: chosen for it alone, or with others. */
function chosenWith(project: string, location: Location): string {
  const others = location.grant.projects.length + location.grant.hiddenProjects - 1;
  return others > 0 ? `${project} and ${plural(others, "other project")}` : `${project} only`;
}

function columns(org: string, project: string, shared: boolean): Column<Location>[] {
  return [
    { id: "status", header: "Status", width: "w-40", cell: (l) => <LocationStatus location={l} /> },
    {
      id: "name",
      header: "Location",
      grow: true,
      cell: (l) => (
        <Link
          to="/$org/settings/locations/$locationId"
          params={{ org, locationId: l.id }}
          className={cn("truncate", rowLink)}
        >
          {l.name}
        </Link>
      ),
    },
    {
      id: "id",
      header: "ID",
      hideBelow: "md",
      cell: (l) => <span className="font-mono type-meta text-muted-foreground">{l.slug}</span>,
    },
    {
      id: "region",
      header: "Region",
      hideBelow: "lg",
      cell: (l) => <span className="text-muted-foreground">{l.region}</span>,
    },
    ...(shared
      ? []
      : [
          {
            id: "grant",
            header: "Granted to",
            hideBelow: "sm" as const,
            cell: (l: Location) =>
              l.grant.allProjects ? (
                <span className="text-muted-foreground">Every project</span>
              ) : (
                <span>{chosenWith(project, l)}</span>
              ),
          },
        ]),
    {
      id: "runners",
      header: "Runners online",
      align: "end",
      cell: (l) => <span className="tabular-nums">{l.runnersOnline}</span>,
    },
  ];
}

function ProjectLocations() {
  const { org, project: slug } = Route.useParams();
  const { data: locations } = useSuspenseQuery(projectLocationsQuery(org, slug));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const project = projects.find((p) => p.slug === slug);
  if (!project) return null;
  const own = locations.filter((l) => l.private);
  const shared = locations.filter((l) => !l.private);
  const settings = (
    <Link to="/$org/settings/locations" params={{ org }} className="text-link hover:underline">
      organization settings
    </Link>
  );
  return (
    <>
      <PageHeader
        title="Locations"
        description={`Where the checks, tests, suites and sessions of ${project.name} may run. Its check form offers these and no others, and the API refuses the rest.`}
      />
      <SettingsCard
        id="private"
        title="Private locations"
        description={`The organization's own locations that run the work of ${project.name}: those open to every project, and those granted to it.`}
        hint={<>Read-only here. Organization admins choose a location's projects in {settings}.</>}
        list={
          <DataTable
            bare
            label="Private locations"
            rows={own}
            rowKey={(l) => l.id}
            columns={columns(org, project.name, false)}
            empty={
              <EmptyState
                variant="inline"
                title={`No private location runs the work of ${project.name}.`}
                description="It runs from the shared locations below until an organization admin grants it one."
              />
            }
          />
        }
      />
      <SettingsCard
        id="shared"
        title="Shared locations"
        description="Run by this server for every organization and every project."
        list={
          <DataTable
            bare
            label="Shared locations"
            rows={shared}
            rowKey={(l) => l.id}
            columns={columns(org, project.name, true)}
            empty={<EmptyState variant="inline" title="This server runs no shared locations." />}
          />
        }
      />
    </>
  );
}
