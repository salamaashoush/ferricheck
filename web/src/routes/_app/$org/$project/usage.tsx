import { createFileRoute, notFound } from "@tanstack/react-router";
import { orgQuery, projectUsageQuery } from "#/api/queries";
import { PageSkeleton } from "#/components/app/skeletons";
import { ProjectUsage } from "#/components/app/usage";

export const Route = createFileRoute("/_app/$org/$project/usage")({
  loader: async ({ context, params }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if (organization.role === "guest") throw notFound();
    await context.queryClient.ensureQueryData(projectUsageQuery(params.org, params.project));
  },
  staticData: { crumb: "Usage", section: "usage" },
  pendingComponent: () => <PageSkeleton template="dashboard" />,
  component: Usage,
});

function Usage() {
  const { org, project } = Route.useParams();
  return <ProjectUsage org={org} project={project} />;
}
