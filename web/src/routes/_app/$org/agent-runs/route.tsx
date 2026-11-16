import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/agent-runs")({
  staticData: { crumb: "Agent runs", section: "agent" },
});
