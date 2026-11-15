import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { locationNamesQuery } from "#/api/queries";
import { SessionsSection } from "#/components/app/sections/sessions";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { sessionsSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/sessions/_section/")({
  validateSearch: sessionsSearch,
  loader: ({ context, params }) => context.queryClient.ensureQueryData(locationNamesQuery(params.org)),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches) }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: Sessions,
});

function Sessions() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <SessionsSection
      org={org}
      project={null}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
