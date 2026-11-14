import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { checksQuery } from "#/api/queries";
import { ChecksSection } from "#/components/app/sections/checks";
import { PageSkeleton } from "#/components/app/skeletons";
import { checksSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/checks/")({
  validateSearch: checksSearch,
  loaderDeps: ({ search }) => ({ project: search.project ?? [] }),
  loader: ({ context, params, deps }) =>
    context.queryClient.ensureQueryData(checksQuery(params.org, null, deps.project)),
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
