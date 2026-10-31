import { createFileRoute } from "@tanstack/react-router";
import { SchedulePage } from "#/components/app/schedule-page";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/alerts/on-call/$scheduleId/_detail")({
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: Detail,
});

function Detail() {
  const { org, scheduleId } = Route.useParams();
  return <SchedulePage org={org} scheduleId={scheduleId} />;
}
