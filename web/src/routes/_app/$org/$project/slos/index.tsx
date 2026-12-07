import { createFileRoute } from "@tanstack/react-router";
import { slosQuery } from "#/api/queries";
import { PageSkeleton } from "#/components/app/skeletons";
import { SlosPage } from "#/components/app/slos";

export const Route = createFileRoute("/_app/$org/$project/slos/")({
  loader: ({ context, params }) => context.queryClient.ensureQueryData(slosQuery(params.org, params.project)),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Slos,
});

function Slos() {
  const { org, project } = Route.useParams();
  return <SlosPage org={org} project={project} />;
}
