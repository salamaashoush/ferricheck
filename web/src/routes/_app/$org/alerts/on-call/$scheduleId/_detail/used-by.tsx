import { createFileRoute } from "@tanstack/react-router";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { ScheduleUses } from "#/components/app/schedule-page";

export const Route = createFileRoute("/_app/$org/alerts/on-call/$scheduleId/_detail/used-by")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Used by") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: UsedBy,
});

function UsedBy() {
  const { org, scheduleId } = Route.useParams();
  return <ScheduleUses org={org} scheduleId={scheduleId} />;
}
