import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { checksQuery, routesQuery } from "#/api/queries";
import { RoutesPanel } from "#/components/app/alert-routes";
import { PanelSkeleton } from "#/components/app/detail-tabs";
import { routesSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/alerts/_tabs/")({
  validateSearch: routesSearch,
  loaderDeps: ({ search }) => ({ project: search.project ?? [] }),
  loader: ({ context, params, deps }) =>
    Promise.all([
      context.queryClient.ensureQueryData(routesQuery(params.org, null, deps.project)),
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
