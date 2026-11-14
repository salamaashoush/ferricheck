import { createFileRoute, useNavigate } from "@tanstack/react-router";

import { DraftsSection } from "#/components/app/sections/drafts";
import { PageSkeleton } from "#/components/app/skeletons";
import { draftsSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/drafts/")({
  validateSearch: draftsSearch,

  pendingComponent: () => <PageSkeleton template="list" />,
  component: Drafts,
});

function Drafts() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <DraftsSection
      org={org}
      project={null}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
