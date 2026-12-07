import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/$project/change-events")({
  staticData: { crumb: "Change events", section: "change-events" },
});
