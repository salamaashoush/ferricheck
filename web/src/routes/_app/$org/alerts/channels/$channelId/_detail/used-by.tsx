import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { channelQuery } from "#/api/queries";
import { ChannelUses } from "#/components/app/channel-page";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";

export const Route = createFileRoute("/_app/$org/alerts/channels/$channelId/_detail/used-by")({
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Used by") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: UsedBy,
});

function UsedBy() {
  const { org, channelId } = Route.useParams();
  const { data: channel } = useSuspenseQuery(channelQuery(org, channelId));
  return <ChannelUses org={org} channel={channel} />;
}
