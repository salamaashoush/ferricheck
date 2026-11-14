import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { SuiteRunsPanel } from "#/components/app/sections/suites";
import { suiteRunsSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/$project/suites/_section/runs")({
  validateSearch: suiteRunsSearch,
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Runs") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: Runs,
});

function Runs() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <SuiteRunsPanel
      org={org}
      project={project}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
      description="Every run of the project's suites, newest first."
    />
  );
}
