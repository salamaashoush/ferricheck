import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/$project/incidents")({
  staticData: { crumb: "Incidents", section: "incidents" },
});
