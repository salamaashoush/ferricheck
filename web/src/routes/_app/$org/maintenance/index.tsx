import { createFileRoute } from "@tanstack/react-router";
import { maintenanceQuery } from "#/api/queries";
import { MaintenanceList } from "#/components/app/maintenance-list";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/maintenance/")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(maintenanceQuery(params.org, null)),
  head: () => ({ meta: [{ title: "Org-wide maintenance · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Maintenance,
});

function Maintenance() {
  const { org } = Route.useParams();
  return <MaintenanceList org={org} project={null} />;
}
