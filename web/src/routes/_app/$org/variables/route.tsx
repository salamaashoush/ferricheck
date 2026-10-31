import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/variables")({
  staticData: { crumb: "Variables", section: "variables" },
});
