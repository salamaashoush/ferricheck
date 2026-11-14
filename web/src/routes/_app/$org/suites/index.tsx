import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { SuitesPanel } from "#/components/app/sections/suites";
import { suitesSearch } from "#/lib/search";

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
