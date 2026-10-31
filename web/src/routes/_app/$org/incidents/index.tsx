import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { IncidentList, incidentsSearch } from "#/components/app/incident-list";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/incidents/")({
  validateSearch: incidentsSearch,
  head: () => ({ meta: [{ title: "All incidents · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Incidents,
});

function Incidents() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <IncidentList
      org={org}
      project={null}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (previous) => ({ ...previous, ...patch }), replace: true })}
    />
  );
}
