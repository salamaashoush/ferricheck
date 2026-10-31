import { createFileRoute, notFound } from "@tanstack/react-router";
import { z } from "zod";
import { channelsQuery, orgQuery } from "#/api/queries";
import { ChannelsPanel } from "#/components/app/alert-channels";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";

export const Route = createFileRoute("/_app/$org/$project/alerts/channels")({
  validateSearch: z.object({ create: z.boolean().optional() }),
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
  return <ChannelsPanel org={org} project={project} />;
}
