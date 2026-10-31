import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { projectAccessQuery, projectsQuery } from "#/api/queries";
import { PageHeader } from "#/components/app/page";
import { ProjectAccessCards } from "#/components/app/project-access";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/$project/settings/access")({
  loader: async ({ context, params }) => {
    const projects = await context.queryClient.ensureQueryData(projectsQuery(params.org));
    const project = projects.find((p) => p.slug === params.project);
    if (project) await context.queryClient.ensureQueryData(projectAccessQuery(params.org, project.id));
  },
  staticData: { crumb: "Access" },
  head: () => ({ meta: [{ title: "Access · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Access,
});

function Access() {
  const { org, project: slug } = Route.useParams();
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const project = projects.find((p) => p.slug === slug);
  if (!project) return null;
  return (
    <>
      <PageHeader title="Access" description={`Who can reach ${project.name}, and with what role.`} />
      <ProjectAccessCards org={org} project={project} />
    </>
  );
}
