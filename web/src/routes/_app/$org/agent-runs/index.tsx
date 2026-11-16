import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { AgentRunsSection } from "#/components/app/sections/agent-runs";
import { PageSkeleton } from "#/components/app/skeletons";
import { agentRunsSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/agent-runs/")({
  validateSearch: agentRunsSearch,
  pendingComponent: () => <PageSkeleton template="list" />,
  component: AgentRuns,
});

function AgentRuns() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <AgentRunsSection
      org={org}
      project={null}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
