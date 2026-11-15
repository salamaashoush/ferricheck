import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { projectLocationsQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { SessionsSection } from "#/components/app/sections/sessions";
import { sessionsSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/$project/sessions/_section/")({
  validateSearch: sessionsSearch,
  loader: ({ context, params }) =>
    context.queryClient.ensureQueryData(projectLocationsQuery(params.org, params.project)),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches) }] }),
  pendingComponent: () => <PanelSkeleton />,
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
