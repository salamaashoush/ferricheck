import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { environmentsQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { EnvironmentsPanel } from "#/components/app/sections/variables";
import { projectListSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/$project/variables/environments")({
  validateSearch: projectListSearch,
  loader: ({ context, params }) => context.queryClient.ensureQueryData(environmentsQuery(params.org, params.project)),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Environments") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: EnvironmentsTab,
});

function EnvironmentsTab() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <EnvironmentsPanel
      org={org}
      project={project}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
