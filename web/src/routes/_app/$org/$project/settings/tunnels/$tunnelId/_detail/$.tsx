import { createFileRoute, notFound } from "@tanstack/react-router";

// An unknown tab of a tunnel that exists: the not-found state in the panel, under the tunnel's own header.
export const Route = createFileRoute("/_app/$org/$project/settings/tunnels/$tunnelId/_detail/$")({
  loader: () => {
    throw notFound();
  },
});
