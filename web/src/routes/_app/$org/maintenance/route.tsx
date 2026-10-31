import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/maintenance")({
  staticData: { crumb: "Maintenance", section: "maintenance" },
});
