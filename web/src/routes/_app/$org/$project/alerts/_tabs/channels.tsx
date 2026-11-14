import { createFileRoute, notFound, useNavigate } from "@tanstack/react-router";
import { channelsQuery, orgQuery } from "#/api/queries";
import { ChannelsPanel } from "#/components/app/alert-channels";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { channelsSearch } from "#/lib/search";

export const Route = createFileRoute("/_app/$org/$project/alerts/_tabs/channels")({
  validateSearch: channelsSearch,
  loader: async ({ context, params }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if (!organization.can.includes("alerts.read")) throw notFound();
    await context.queryClient.ensureQueryData(channelsQuery(params.org));
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Channels") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: Channels,
});

function Channels() {
  const { org, project } = Route.useParams();
  const navigate = useNavigate({ from: Route.fullPath });
  return (
    <ChannelsPanel
      org={org}
      project={project}
      search={Route.useSearch()}
      onSearch={(patch) => void navigate({ search: (prev) => ({ ...prev, ...patch }), replace: true })}
    />
  );
}
