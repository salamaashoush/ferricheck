import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { projectLocationsQuery } from "#/api/queries";
import { DraftsSection } from "#/components/app/sections/drafts";
import { PageSkeleton } from "#/components/app/skeletons";
import { draftsSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/$project/drafts/")({
  validateSearch: draftsSearch,
  loader: ({ context, params }) =>
    context.queryClient.ensureQueryData(projectLocationsQuery(params.org, params.project)),
  pendingComponent: () => <PageSkeleton template="list" />,
  component: Drafts,
});

function Drafts() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <DraftsSection
      org={org}
      project={project}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
