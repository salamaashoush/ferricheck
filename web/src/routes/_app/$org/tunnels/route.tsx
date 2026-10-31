import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/tunnels")({
  staticData: { crumb: "Tunnels", section: "tunnels" },
});
