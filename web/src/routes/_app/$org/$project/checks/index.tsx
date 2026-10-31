import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { checksQuery } from "#/api/queries";
import { ChecksSection, checksSearch } from "#/components/app/sections/checks";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/$project/checks/")({
  validateSearch: checksSearch,
  loader: ({ context, params }) => context.queryClient.ensureQueryData(checksQuery(params.org, params.project)),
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
