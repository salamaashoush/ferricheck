import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { projectLocationsQuery } from "#/api/queries";
import { SessionsSection } from "#/components/app/sections/sessions";
import { PageSkeleton } from "#/components/app/skeletons";
import { sessionsSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/$project/sessions/")({
  validateSearch: sessionsSearch,
  loader: ({ context, params }) =>
    context.queryClient.ensureQueryData(projectLocationsQuery(params.org, params.project)),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Sessions,
});

function Sessions() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <SessionsSection
      org={org}
      project={project}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
