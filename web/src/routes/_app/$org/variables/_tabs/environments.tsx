import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { orgEnvironmentsQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { EnvironmentsPanel, projectListSearch } from "#/components/app/sections/variables";

export const Route = createFileRoute("/_app/$org/variables/_tabs/environments")({
  validateSearch: projectListSearch,
  loaderDeps: ({ search }) => ({ project: search.project ?? [] }),
  loader: ({ context, params, deps }) =>
    context.queryClient.ensureInfiniteQueryData(orgEnvironmentsQuery(params.org, deps.project)),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Environments") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: EnvironmentsTab,
});

function EnvironmentsTab() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <EnvironmentsPanel
      org={org}
      project={null}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
