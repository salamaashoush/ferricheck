import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { z } from "zod";
import { maintenanceQuery } from "#/api/queries";
import { MaintenanceList } from "#/components/app/maintenance-list";
import { projectFacet } from "#/components/app/scope";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/maintenance/")({
  validateSearch: z.object({ project: projectFacet }),
  loaderDeps: ({ search }) => ({ project: search.project ?? [] }),
  loader: ({ context, params, deps }) =>
    context.queryClient.ensureQueryData(maintenanceQuery(params.org, null, deps.project)),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Maintenance,
});

function Maintenance() {
  const { org } = Route.useParams();
  const { project } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <MaintenanceList
      org={org}
      project={null}
      facet={project ?? []}
      onFacet={(value) => void navigate({ search: { project: value }, replace: true })}
    />
  );
}
