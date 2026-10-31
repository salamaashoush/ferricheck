import { createFileRoute } from "@tanstack/react-router";
import { checkAlertingQuery } from "#/api/queries";
import { CheckAlerting } from "#/components/app/check-alerting";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";

export const Route = createFileRoute("/_app/$org/$project/checks/$checkId/_detail/alerts")({
  loader: ({ context, params }) =>
    context.queryClient.ensureQueryData(checkAlertingQuery(params.org, params.project, params.checkId)),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Alerts") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: AlertsTab,
});

function AlertsTab() {
  const { org, project, checkId } = Route.useParams();
  return <CheckAlerting org={org} project={project} check={checkId} />;
}
