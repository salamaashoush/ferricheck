import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/settings/tunnels")({
  staticData: { crumb: "Tunnels" },
});
