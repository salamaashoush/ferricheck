import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { SuitesPanel, suitesSearch } from "#/components/app/sections/suites";

export const Route = createFileRoute("/_app/$org/suites/")({
  validateSearch: suitesSearch,
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches) }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: Suites,
});

function Suites() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <SuitesPanel
      org={org}
      project={null}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
