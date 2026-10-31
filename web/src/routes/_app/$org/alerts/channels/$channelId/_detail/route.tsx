import { createFileRoute } from "@tanstack/react-router";
import { ChannelPage } from "#/components/app/channel-page";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/alerts/channels/$channelId/_detail")({
  pendingComponent: () => <PageSkeleton template="detail" />,
  component: Detail,
});

function Detail() {
  const { org, channelId } = Route.useParams();
  return <ChannelPage org={org} channelId={channelId} />;
}
