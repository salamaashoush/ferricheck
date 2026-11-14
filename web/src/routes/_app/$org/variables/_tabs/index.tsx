import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { orgVariablesQuery } from "#/api/queries";
import { PanelSkeleton } from "#/components/app/detail-tabs";
import { VariablesPanel } from "#/components/app/sections/variables";
import { variablesSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/variables/_tabs/")({
  validateSearch: variablesSearch,
  loaderDeps: ({ search }) => ({ project: search.project ?? [], kind: search.kind, q: search.q }),
  loader: ({ context, params, deps }) =>
    context.queryClient.ensureInfiniteQueryData(
      orgVariablesQuery(params.org, deps.project, { kind: deps.kind, q: deps.q?.trim() || undefined }),
    ),
  pendingComponent: () => <PanelSkeleton />,
  component: VariablesTab,
});

function VariablesTab() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <VariablesPanel
      org={org}
      project={null}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
