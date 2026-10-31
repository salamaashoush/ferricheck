import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { channelsQuery, checksQuery, escalationPoliciesQuery, routesQuery } from "#/api/queries";
import { RoutesPanel, routesSearch } from "#/components/app/alert-routes";
import { PanelSkeleton } from "#/components/app/detail-tabs";

export const Route = createFileRoute("/_app/$org/$project/alerts/")({
  validateSearch: routesSearch,
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(routesQuery(params.org, params.project, [])),
      context.queryClient.ensureQueryData(channelsQuery(params.org)),
      context.queryClient.ensureQueryData(escalationPoliciesQuery(params.org)),
      context.queryClient.ensureQueryData(checksQuery(params.org, params.project)),
    ]),
  pendingComponent: () => <PanelSkeleton />,
  component: Routes,
});

function Routes() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <RoutesPanel
      org={org}
      project={project}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
