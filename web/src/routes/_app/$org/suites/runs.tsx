import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { SuiteRunsPanel } from "#/components/app/sections/suites";
import { suiteRunsSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/suites/runs")({
  validateSearch: suiteRunsSearch,
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Runs") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: Runs,
});

function Runs() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <SuiteRunsPanel
      org={org}
      project={null}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
      description="Every run of every suite you can see, newest first. Each opens under its suite."
    />
  );
}
