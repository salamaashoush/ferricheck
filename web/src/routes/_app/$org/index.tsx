import { createFileRoute, redirect } from "@tanstack/react-router";
import { FolderOpen } from "lucide-react";
import { projectsQuery } from "#/api/queries";
import { EmptyState } from "#/components/app/empty-state";
import { Page, PageHeader, Panel } from "#/components/app/page";

export const Route = createFileRoute("/_app/$org/")({
  loader: async ({ context, params }) => {
    const projects = await context.queryClient.ensureQueryData(projectsQuery(params.org));
    const project = projects.find((p) => p.slug === context.lastProject) ?? projects[0];
    if (project) throw redirect({ to: "/$org/$project", params: { org: params.org, project: project.slug } });
  },
  head: () => ({ meta: [{ title: "Overview · ferricheck" }] }),
  component: NoProject,
});

function NoProject() {
  return (
    <Page>
      <PageHeader title="Overview" />
      <Panel>
        <EmptyState
          icon={FolderOpen}
          title="Nothing here for you yet"
          description="You reach no project in this organization. A project's admins can add you to theirs."
        />
      </Panel>
    </Page>
  );
}
