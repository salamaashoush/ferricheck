import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { FolderKanban, Plus } from "lucide-react";
import { z } from "zod";
import { orgQuery, projectsQuery } from "#/api/queries";
import { EmptyState } from "#/components/app/empty-state";
import { FilterBar } from "#/components/app/filter-bar";
import { NewProjectDialog } from "#/components/app/new-project";
import { Page, PageHeader } from "#/components/app/page";
import { ProjectsTable } from "#/components/app/projects-table";
import { PageSkeleton } from "#/components/app/skeletons";
import { SearchField } from "#/components/app/toolbar";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { Button } from "#/components/ui/button";

export const Route = createFileRoute("/_app/$org/projects")({
  validateSearch: z.object({ q: z.string().optional(), create: z.boolean().optional() }),
  staticData: { crumb: "All projects" },
  head: () => ({ meta: [{ title: "All projects · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Projects,
});

function Projects() {
  const { org } = Route.useParams();
  const search = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const [query, setQuery] = useState(search.q ?? "");
  const [creating, setCreating] = useCreateDialog();
  const create = organization.can.includes("projects.create");
  const needle = search.q?.toLowerCase();
  const shown = needle
    ? projects.filter((p) => p.name.toLowerCase().includes(needle) || p.slug.includes(needle))
    : projects;
  const action = create && (
    <Button onClick={() => setCreating(true)}>
      <Plus /> New project
    </Button>
  );
  return (
    <Page>
      <PageHeader
        title="All projects"
        description={`Every project you reach in ${organization.name}, worst first.`}
        actions={action}
      />
      {projects.length > 0 && (
        <FilterBar
          active={search.q ? 1 : 0}
          onClear={() => {
            setQuery("");
            void navigate({ search: {}, replace: true });
          }}
        >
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
      <ProjectsTable
        org={org}
        projects={shown}
        empty={
          needle ? (
            <EmptyState
              icon={FolderKanban}
              title={`No project matches "${search.q}"`}
              description="Search by a project's name or slug."
              action={
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => {
                    setQuery("");
                    void navigate({ search: {}, replace: true });
                  }}
                >
                  Clear filters
                </Button>
              }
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
      {create && <NewProjectDialog org={org} orgName={organization.name} open={creating} onOpenChange={setCreating} />}
    </Page>
  );
}
