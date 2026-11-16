import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/$project/agent-runs")({
  staticData: { crumb: "Agent runs", section: "agent" },
});
