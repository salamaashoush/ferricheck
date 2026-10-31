import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/$project/maintenance")({
  staticData: { crumb: "Maintenance", section: "maintenance" },
});
