import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { locationNamesQuery } from "#/api/queries";
import { RunsSection } from "#/components/app/sections/runs";
import { PageSkeleton } from "#/components/app/skeletons";
import { runsSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/runs/")({
  validateSearch: runsSearch,
  loader: ({ context, params }) => context.queryClient.ensureQueryData(locationNamesQuery(params.org)),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Runs,
});

function Runs() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <RunsSection
      org={org}
      project={null}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
