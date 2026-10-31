import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { IncidentList, incidentsSearch } from "#/components/app/incident-list";
import { PanelSkeleton } from "#/components/app/detail-tabs";

export const Route = createFileRoute("/_app/$org/$project/incidents/_list/")({
  validateSearch: incidentsSearch,
  pendingComponent: () => <PanelSkeleton />,
  component: Incidents,
});

function Incidents() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <IncidentList
      org={org}
      project={project}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (previous) => ({ ...previous, ...patch }), replace: true })}
    />
  );
}
