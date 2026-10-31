import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { channelsQuery, checksQuery, escalationPoliciesQuery, routesQuery } from "#/api/queries";
import { RoutesPanel, routesSearch } from "#/components/app/alert-routes";
import { PanelSkeleton } from "#/components/app/detail-tabs";

export const Route = createFileRoute("/_app/$org/alerts/")({
  validateSearch: routesSearch,
  loaderDeps: ({ search }) => ({ project: search.project ?? [] }),
  loader: ({ context, params, deps }) =>
    Promise.all([
      context.queryClient.ensureQueryData(routesQuery(params.org, null, deps.project)),
      context.queryClient.ensureQueryData(channelsQuery(params.org)),
      context.queryClient.ensureQueryData(escalationPoliciesQuery(params.org)),
      context.queryClient.ensureQueryData(checksQuery(params.org, null)),
    ]),
  pendingComponent: () => <PanelSkeleton />,
  component: Routes,
});

function Routes() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <RoutesPanel
      org={org}
      project={null}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
