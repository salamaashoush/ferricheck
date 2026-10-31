import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/$project/runs")({
  staticData: { crumb: "Runs", section: "runs" },
});
