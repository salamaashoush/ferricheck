import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { checksPageQuery } from "#/api/queries";
import { ChecksSection } from "#/components/app/sections/checks";
import { PageSkeleton } from "#/components/app/skeletons";
import { checksPageFilter, checksSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/$project/checks/")({
  validateSearch: checksSearch,
  loaderDeps: ({ search }) => checksPageFilter(search),
  loader: ({ context, params, deps }) =>
    context.queryClient.ensureInfiniteQueryData(checksPageQuery(params.org, params.project, [], deps)),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Checks,
});

function Checks() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <ChecksSection
      org={org}
      project={project}
      filters={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
