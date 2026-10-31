import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { environmentsQuery, secretsQuery, variablesQuery } from "#/api/queries";
import { PanelSkeleton } from "#/components/app/detail-tabs";
import { ValuesPanel, valuesSearch } from "#/components/app/sections/variables";

export const Route = createFileRoute("/_app/$org/$project/variables/")({
  validateSearch: valuesSearch,
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(variablesQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(secretsQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(environmentsQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(variablesQuery(params.org, null)),
      context.queryClient.ensureQueryData(secretsQuery(params.org, null)),
    ]),
  pendingComponent: () => <PanelSkeleton />,
  component: VariablesTab,
});

function VariablesTab() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <ValuesPanel
      org={org}
      kind="variable"
      project={project}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
