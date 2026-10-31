import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { FolderKanban, Plus, Trash2 } from "lucide-react";
import { z } from "zod";
import type { Schemas } from "#/api/client";
import { deletedProjectsQuery, orgQuery, projectsQuery } from "#/api/queries";
import { DataTable } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FilterBar } from "#/components/app/filter-bar";
import { NewProjectDialog } from "#/components/app/new-project";
import { Page, PageHeader } from "#/components/app/page";
import { RestoreProject, daysLeft } from "#/components/app/project-lifecycle";
import { ProjectsTable } from "#/components/app/projects-table";
import { PageSkeleton } from "#/components/app/skeletons";
import { Timestamp } from "#/components/app/time";
import { SearchField, SegmentedControl } from "#/components/app/toolbar";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { Button } from "#/components/ui/button";

const STATES = ["active", "archived", "deleted"] as const;
type State = (typeof STATES)[number];

export const Route = createFileRoute("/_app/$org/projects")({
  validateSearch: z.object({
    q: z.string().optional(),
    create: z.boolean().optional(),
    state: z.enum(STATES).optional(),
  }),
  staticData: { crumb: "All projects" },
  head: () => ({ meta: [{ title: "All projects · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Projects,
});

function deletedColumns(org: string): Column<Schemas["DeletedProject"]>[] {
  return [
    {
      id: "name",
      header: "Project",
      grow: true,
      cell: (p) => (
        <span className="flex min-w-0 items-baseline gap-2">
          <span className="truncate font-medium">{p.name}</span>
          <span className="hidden truncate font-mono type-meta text-faint sm:inline">{p.slug}</span>
        </span>
      ),
    },
    {
      id: "deleted",
      header: "Deleted",
      hideBelow: "md",
      width: "w-64",
      cell: (p) => (
        <span className="text-muted-foreground">
          <Timestamp iso={p.deletedAt} />
          {p.deletedBy && ` by ${p.deletedBy}`}
        </span>
      ),
    },
    {
      id: "left",
      header: "Purged in",
      align: "end",
      width: "w-28",
      cell: (p) => {
        const days = daysLeft(p);
        return (
          <span className="tabular-nums" suppressHydrationWarning>
            {days === 1 ? "1 day" : `${days} days`}
          </span>
        );
      },
    },
    {
      id: "restore",
      header: <span className="sr-only">Restore</span>,
      align: "end",
      width: "w-32",
      cell: (p) => <RestoreProject org={org} project={p} />,
    },
  ];
}

function Projects() {
  const { org } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const deleted = useQuery(deletedProjectsQuery(org));
  const [query, setQuery] = useState(search.q ?? "");
  const [creating, setCreating] = useCreateDialog();
  const create = organization.can.includes("projects.create");
  const state: State = search.state ?? "active";
  const needle = search.q?.toLowerCase();
  const matches = (p: { name: string; slug: string }) =>
    !needle || p.name.toLowerCase().includes(needle) || p.slug.includes(needle);
  const active = projects.filter((p) => !p.archivedAt);
  const archived = projects.filter((p) => p.archivedAt);
  const restorable = deleted.data ?? [];
  const clear = () => {
    setQuery("");
    void navigate({ search: (prev) => ({ state: prev.state }), replace: true });
  };
  const action = create && (
    <Button onClick={() => setCreating(true)}>
      <Plus /> New project
    </Button>
  );
  const noMatch = (
    <EmptyState
      icon={FolderKanban}
      title={`No project matches "${search.q}"`}
      description="Search by a project's name or slug."
      action={
        <Button variant="outline" size="sm" onClick={clear}>
          Clear filters
        </Button>
      }
    />
  );
  return (
    <Page>
      <PageHeader
        title="All projects"
        description={`Every project you reach in ${organization.name}, worst first.`}
        actions={action}
      />
      {(projects.length > 0 || restorable.length > 0) && (
        <FilterBar active={search.q ? 1 : 0} onClear={clear}>
          <SegmentedControl
            label="Projects to show"
            value={state}
            onChange={(next) =>
              void navigate({
                search: (prev) => ({ ...prev, state: next === "active" ? undefined : next }),
                replace: true,
              })
            }
            items={[
              { value: "active", label: "Active", count: active.length },
              { value: "archived", label: "Archived", count: archived.length },
              { value: "deleted", label: "Recently deleted", count: restorable.length },
            ]}
          />
          <SearchField
            value={query}
            onChange={(value) => {
              setQuery(value);
              void navigate({ search: (prev) => ({ ...prev, q: value || undefined }), replace: true });
            }}
            placeholder="Search projects"
            label="Filter projects"
          />
        </FilterBar>
      )}
      {state === "deleted" ? (
        <DataTable
          label="Recently deleted projects"
          rows={deleted.data?.filter(matches)}
          loading={deleted.isPending}
          error={deleted.error}
          onRetry={() => void deleted.refetch()}
          rowKey={(p) => p.id}
          columns={deletedColumns(org)}
          footer={
            restorable.length > 0 && (
              <p className="border-t px-4 py-3 type-meta text-muted-foreground">
                Each is purged 30 days after it was deleted, with its runs and stored artifacts. Its admins and the
                organization's admins can restore it until then.
              </p>
            )
          }
          empty={
            needle ? (
              noMatch
            ) : (
              <EmptyState
                icon={Trash2}
                title="No recently deleted project"
                description="A project its admins delete stays here for 30 days, to restore."
              />
            )
          }
        />
      ) : (
        <ProjectsTable
          org={org}
          projects={(state === "archived" ? archived : active).filter(matches)}
          empty={
            needle ? (
              noMatch
            ) : state === "archived" ? (
              <EmptyState
                icon={FolderKanban}
                title="No archived project"
                description="An archived project keeps its history and runs nothing, for a product that is retired."
              />
            ) : (
              <EmptyState
                icon={FolderKanban}
                title={
                  create
                    ? "Create your first project"
                    : `You have not been added to a project in ${organization.name} yet`
                }
                description={
                  create
                    ? "A project holds one team's or product's checks, configuration and access."
                    : "A project's admins can add you to theirs."
                }
                action={
                  create && (
                    <Button size="sm" onClick={() => setCreating(true)}>
                      <Plus /> New project
                    </Button>
                  )
                }
              />
            )
          }
        />
      )}
      {create && <NewProjectDialog org={org} orgName={organization.name} open={creating} onOpenChange={setCreating} />}
    </Page>
  );
}
