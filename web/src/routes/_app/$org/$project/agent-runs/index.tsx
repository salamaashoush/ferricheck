import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { projectLocationsQuery } from "#/api/queries";
import { AgentRunsSection } from "#/components/app/sections/agent-runs";
import { PageSkeleton } from "#/components/app/skeletons";
import { agentRunsSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/$project/agent-runs/")({
  validateSearch: agentRunsSearch,
  loader: ({ context, params }) =>
    context.queryClient.ensureQueryData(projectLocationsQuery(params.org, params.project)),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: AgentRuns,
});

function AgentRuns() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <AgentRunsSection
      org={org}
      project={project}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
