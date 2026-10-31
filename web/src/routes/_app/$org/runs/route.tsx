import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/runs")({
  staticData: { crumb: "Runs", section: "runs" },
});
