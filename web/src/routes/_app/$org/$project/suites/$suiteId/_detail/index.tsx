import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { SuiteRunsPanel } from "#/components/app/sections/suites";
import { suiteRunsSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/$project/suites/$suiteId/_detail/")({
  validateSearch: suiteRunsSearch.omit({ project: true }),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches) }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: Runs,
});

function Runs() {
  const { org, project, suiteId } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <SuiteRunsPanel
      org={org}
      project={project}
      suite={suiteId}
      search={{ ...Route.useSearch(), project: undefined }}
      onSearch={(patch) =>
        void navigate({
          search: (prev) => ({
            ...prev,
            status: patch.status ?? prev.status,
            branch: "branch" in patch ? patch.branch : prev.branch,
          }),
          replace: true,
        })
      }
      description="Every run of the suite, newest first."
    />
  );
}
