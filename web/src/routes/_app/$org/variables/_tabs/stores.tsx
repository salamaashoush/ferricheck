import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { StoresPanel } from "#/components/app/secret-stores";
import { storesSearch } from "#/lib/search";
import { secretStoresQuery } from "#/api/queries";

export const Route = createFileRoute("/_app/$org/variables/_tabs/stores")({
  validateSearch: storesSearch,
  loader: ({ context, params }) => context.queryClient.ensureQueryData(secretStoresQuery(params.org)),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Stores") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: StoresTab,
});

function StoresTab() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <StoresPanel
      org={org}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
