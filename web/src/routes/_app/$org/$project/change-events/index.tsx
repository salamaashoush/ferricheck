import { createFileRoute } from "@tanstack/react-router";
import { changeEventsQuery } from "#/api/queries";
import { ChangeEventsPage } from "#/components/app/change-events";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/$project/change-events/")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(changeEventsQuery(params.org, params.project)),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: ChangeEvents,
});

function ChangeEvents() {
  const { org, project } = Route.useParams();
  return <ChangeEventsPage org={org} project={project} />;
}
