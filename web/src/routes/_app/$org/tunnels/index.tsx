import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { tunnelsQuery } from "#/api/queries";
import { TunnelsSection } from "#/components/app/sections/tunnels";
import { PageSkeleton } from "#/components/app/skeletons";
import { tunnelsSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/tunnels/")({
  validateSearch: tunnelsSearch,
  loaderDeps: ({ search }) => ({ ended: search.ended ?? false, project: search.project ?? [] }),
  loader: ({ context, params, deps }) =>
    context.queryClient.ensureQueryData(tunnelsQuery(params.org, null, deps.ended, deps.project)),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Tunnels,
});

function Tunnels() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <TunnelsSection
      org={org}
      project={null}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
