import { createFileRoute } from "@tanstack/react-router";
import { checksQuery, maintenanceQuery } from "#/api/queries";
import { MaintenanceList } from "#/components/app/maintenance-list";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/$project/maintenance/")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(maintenanceQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(checksQuery(params.org, params.project)),
    ]),
  head: () => ({ meta: [{ title: "Maintenance · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Maintenance,
});

function Maintenance() {
  const { org, project } = Route.useParams();
  return <MaintenanceList org={org} project={project} />;
}
