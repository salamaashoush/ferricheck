import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/$project/checks")({
  staticData: { crumb: "Checks", section: "checks" },
});
