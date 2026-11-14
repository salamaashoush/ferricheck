import { createFileRoute, notFound, useNavigate } from "@tanstack/react-router";
import { orgQuery, schedulesQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { SchedulesPanel } from "#/components/app/schedules";
import { schedulesSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/alerts/_tabs/on-call")({
  validateSearch: schedulesSearch,
  loader: async ({ context, params }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if (!organization.can.includes("alerts.read")) throw notFound();
    await context.queryClient.ensureQueryData(schedulesQuery(params.org));
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "On call") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: OnCall,
});

function OnCall() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <SchedulesPanel
      org={org}
      project={null}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
