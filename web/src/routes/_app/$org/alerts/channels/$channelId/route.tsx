import { Outlet, createFileRoute, notFound } from "@tanstack/react-router";
import { channelQuery, orgQuery } from "#/api/queries";

export const Route = createFileRoute("/_app/$org/alerts/channels/$channelId")({
  loader: async ({ context, params }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if (!organization.can.includes("alerts.read")) throw notFound();
    const channel = await context.queryClient.ensureQueryData(channelQuery(params.org, params.channelId));
    return { crumb: channel.name };
  },
  component: Outlet,
});
