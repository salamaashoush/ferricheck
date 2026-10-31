import { createFileRoute } from "@tanstack/react-router";
import { statusPagesQuery } from "#/api/queries";
import { StatusPagesSection, statusPagesSearch } from "#/components/app/sections/status-pages";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/status-pages/")({
  validateSearch: statusPagesSearch,
  loader: ({ context, params }) => context.queryClient.ensureQueryData(statusPagesQuery(params.org)),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: StatusPages,
});

function StatusPages() {
  const { org } = Route.useParams();
  return <StatusPagesSection org={org} project={null} />;
}
