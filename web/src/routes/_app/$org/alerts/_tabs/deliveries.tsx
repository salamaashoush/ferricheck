import { createFileRoute, notFound, useNavigate } from "@tanstack/react-router";
import { channelsQuery, deliveriesQuery, orgQuery } from "#/api/queries";
import { DeliveriesPanel, deliveriesSearch } from "#/components/app/alert-channels";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";

export const Route = createFileRoute("/_app/$org/alerts/deliveries")({
  validateSearch: deliveriesSearch,
  loaderDeps: ({ search }) => ({ channel: search.channel }),
  loader: async ({ context, params, deps }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if (!organization.can.includes("alerts.read")) throw notFound();
    await Promise.all([
      context.queryClient.ensureQueryData(channelsQuery(params.org)),
      context.queryClient.ensureInfiniteQueryData(deliveriesQuery(params.org, deps.channel)),
    ]);
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Deliveries") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: Deliveries,
});

function Deliveries() {
  const { org } = Route.useParams();
  const { channel } = Route.useSearch();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <DeliveriesPanel
      org={org}
      channel={channel}
      onChannel={(next) => void navigate({ search: (prev) => ({ ...prev, channel: next }), replace: true })}
    />
  );
}
