import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { statusPagesQuery } from "#/api/queries";
import { StatusPagesSection } from "#/components/app/sections/status-pages";
import { PageSkeleton } from "#/components/app/skeletons";
import { statusPagesSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/status-pages/")({
  validateSearch: statusPagesSearch,
  loaderDeps: ({ search }) => ({ project: search.project ?? [] }),
  loader: ({ context, params, deps }) =>
    context.queryClient.ensureQueryData(statusPagesQuery(params.org, deps.project)),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: StatusPages,
});

function StatusPages() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <StatusPagesSection
      org={org}
      project={null}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (previous) => ({ ...previous, ...patch }), replace: true })}
    />
  );
}
