import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { statusPagesQuery } from "#/api/queries";
import { StatusPagesSection } from "#/components/app/sections/status-pages";
import { PageSkeleton } from "#/components/app/skeletons";
import { statusPagesSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/$project/status-pages/")({
  validateSearch: statusPagesSearch,
  staticData: { crumb: "Status pages", section: "status-pages" },
  loader: ({ context, params }) => context.queryClient.ensureQueryData(statusPagesQuery(params.org, [params.project])),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: StatusPages,
});

function StatusPages() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <StatusPagesSection
      org={org}
      project={project}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (previous) => ({ ...previous, ...patch }), replace: true })}
    />
  );
}
