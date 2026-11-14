import { createFileRoute, notFound, useNavigate } from "@tanstack/react-router";
import { deliveriesQuery, orgQuery } from "#/api/queries";
import { DeliveriesPanel } from "#/components/app/deliveries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { deliveriesSearch, deliveryFilters } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/$project/alerts/_tabs/deliveries")({
  validateSearch: deliveriesSearch,
  loaderDeps: ({ search }) => ({ search }),
  loader: async ({ context, params, deps }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if (!organization.can.includes("alerts.read")) throw notFound();
    await context.queryClient.ensureInfiniteQueryData(
      deliveriesQuery(params.org, params.project, deliveryFilters(deps.search, params.project)),
    );
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Deliveries") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: Deliveries,
});

function Deliveries() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <DeliveriesPanel
      org={org}
      project={project}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
