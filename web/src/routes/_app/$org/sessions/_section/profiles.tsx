import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { ProfilesPanel } from "#/components/app/sections/profiles";
import { projectListSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/sessions/_section/profiles")({
  validateSearch: projectListSearch,
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Profiles") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: ProfilesTab,
});

function ProfilesTab() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <ProfilesPanel
      org={org}
      project={null}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
