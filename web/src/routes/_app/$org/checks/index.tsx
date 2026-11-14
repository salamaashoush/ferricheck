import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { checksPageQuery } from "#/api/queries";
import { ChecksSection } from "#/components/app/sections/checks";
import { PageSkeleton } from "#/components/app/skeletons";
import { checksPageFilter, checksSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/checks/")({
  validateSearch: checksSearch,
  loaderDeps: ({ search }) => ({ project: search.project ?? [], filter: checksPageFilter(search) }),
  loader: ({ context, params, deps }) =>
    context.queryClient.ensureInfiniteQueryData(checksPageQuery(params.org, null, deps.project, deps.filter)),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Checks,
});

function Checks() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <ChecksSection
      org={org}
      project={null}
      filters={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
