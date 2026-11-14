import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { environmentsQuery, projectVariablesQuery } from "#/api/queries";
import { PanelSkeleton } from "#/components/app/detail-tabs";
import { VariablesPanel } from "#/components/app/sections/variables";
import { variablesSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/$project/variables/")({
  validateSearch: variablesSearch,
  loaderDeps: ({ search }) => ({ environment: search.environment }),
  loader: ({ context, params, deps }) =>
    Promise.all([
      context.queryClient.ensureQueryData(projectVariablesQuery(params.org, params.project, deps.environment)),
      context.queryClient.ensureQueryData(environmentsQuery(params.org, params.project)),
    ]),
  pendingComponent: () => <PanelSkeleton />,
  component: VariablesTab,
});

function VariablesTab() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <VariablesPanel
      org={org}
      project={project}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
