import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { deliveriesQuery } from "#/api/queries";
import { DeliveriesPanel } from "#/components/app/deliveries";
import { PanelSkeleton } from "#/components/app/detail-tabs";
import { deliveriesSearch, deliveryFilters } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/alerts/channels/$channelId/_detail/")({
  validateSearch: deliveriesSearch,
  loaderDeps: ({ search }) => ({ search }),
  loader: ({ context, params, deps }) =>
    context.queryClient.ensureInfiniteQueryData(
      deliveriesQuery(params.org, null, deliveryFilters(deps.search, null, params.channelId)),
    ),
  pendingComponent: () => <PanelSkeleton />,
  component: Deliveries,
});

function Deliveries() {
  const { org, channelId } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <DeliveriesPanel
      org={org}
      project={null}
      channel={channelId}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
