import { createFileRoute } from "@tanstack/react-router";
import { statusPagesQuery } from "#/api/queries";
import { StatusPagesSection, statusPagesSearch } from "#/components/app/sections/status-pages";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/$project/status-pages/")({
  validateSearch: statusPagesSearch,
  staticData: { crumb: "Status pages", section: "status-pages" },
  loader: ({ context, params }) => context.queryClient.ensureQueryData(statusPagesQuery(params.org, [params.project])),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: StatusPages,
});

function StatusPages() {
  const { org, project } = Route.useParams();
  return <StatusPagesSection org={org} project={project} />;
}
