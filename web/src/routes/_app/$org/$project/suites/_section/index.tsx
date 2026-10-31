import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { SuitesSection, suitesSearch } from "#/components/app/sections/suites";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/$project/suites/")({
  validateSearch: suitesSearch,
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Suites,
});

function Suites() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <SuitesSection
      org={org}
      project={project}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
