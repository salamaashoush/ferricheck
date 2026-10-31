import { createFileRoute, notFound } from "@tanstack/react-router";

// An unknown tab of a channel that exists: the not-found state in the panel, under the channel's own header.
export const Route = createFileRoute("/_app/$org/alerts/channels/$channelId/_detail/$")({
  loader: () => {
    throw notFound();
  },
});
