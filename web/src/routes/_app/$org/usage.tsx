import { createFileRoute, notFound } from "@tanstack/react-router";
import { billingQuery, meteredUsageQuery, orgQuery, projectsUsageQuery, usageQuery } from "#/api/queries";
import { PageSkeleton } from "#/components/app/skeletons";
import { OrganizationUsage } from "#/components/app/usage";
import { serverMetaQueryOptions } from "#/lib/meta";

export const Route = createFileRoute("/_app/$org/usage")({
  loader: async ({ context, params }) => {
    const [organization, meta] = await Promise.all([
      context.queryClient.ensureQueryData(orgQuery(params.org)),
      context.queryClient.ensureQueryData(serverMetaQueryOptions),
    ]);
    // Usage is the organization's whole, which a guest reaching some projects does not read.
    if (organization.role === "guest") throw notFound();
    await Promise.all([
      context.queryClient.ensureQueryData(usageQuery(params.org)),
      context.queryClient.ensureQueryData(meteredUsageQuery(params.org)),
      ...(meta.plans || meta.billing ? [context.queryClient.ensureQueryData(billingQuery(params.org))] : []),
      context.queryClient.ensureQueryData(projectsUsageQuery(params.org)),
    ]);
  },
  staticData: { crumb: "Usage", section: "usage" },
  pendingComponent: () => <PageSkeleton template="dashboard" />,
  component: Usage,
});

function Usage() {
  const { org } = Route.useParams();
  return <OrganizationUsage org={org} />;
}
