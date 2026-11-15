import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { browserProfilesQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { ProfilesPanel } from "#/components/app/sections/profiles";
import { projectListSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/$project/sessions/_section/profiles")({
  validateSearch: projectListSearch,
  loader: ({ context, params }) =>
    context.queryClient.ensureQueryData(browserProfilesQuery(params.org, params.project)),
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Profiles") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: ProfilesTab,
});

function ProfilesTab() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <ProfilesPanel
      org={org}
      project={project}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
