import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { environmentsQuery, secretsQuery, variablesQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { ValuesPanel, valuesSearch } from "#/components/app/sections/variables";

export const Route = createFileRoute("/_app/$org/$project/variables/secrets")({
  validateSearch: valuesSearch,
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(variablesQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(secretsQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(environmentsQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(variablesQuery(params.org, null)),
      context.queryClient.ensureQueryData(secretsQuery(params.org, null)),
    ]),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Secrets") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: SecretsTab,
});

function SecretsTab() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <ValuesPanel
      org={org}
      kind="secret"
      project={project}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
