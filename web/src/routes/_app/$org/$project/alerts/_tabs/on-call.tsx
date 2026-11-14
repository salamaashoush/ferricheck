import { createFileRoute, notFound, useNavigate } from "@tanstack/react-router";
import { escalationPoliciesQuery, orgQuery, routesQuery, schedulesQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { SchedulesPanel } from "#/components/app/schedules";
import { schedulesSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/$project/alerts/_tabs/on-call")({
  validateSearch: schedulesSearch,
  loader: async ({ context, params }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if (!organization.can.includes("alerts.read")) throw notFound();
    await Promise.all([
      context.queryClient.ensureQueryData(schedulesQuery(params.org)),
      context.queryClient.ensureQueryData(escalationPoliciesQuery(params.org)),
      context.queryClient.ensureQueryData(routesQuery(params.org, params.project)),
    ]);
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "On call") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: OnCall,
});

function OnCall() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <SchedulesPanel
      org={org}
      project={project}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
