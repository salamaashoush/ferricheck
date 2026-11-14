import { createFileRoute, useNavigate } from "@tanstack/react-router";
import { FollowUpList } from "#/components/app/follow-ups";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { followUpsSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/incidents/_list/follow-ups")({
  validateSearch: followUpsSearch,
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Follow-ups") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: FollowUps,
});

function FollowUps() {
  const { org } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <FollowUpList
      org={org}
      project={null}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (previous) => ({ ...previous, ...patch }), replace: true })}
    />
  );
}
