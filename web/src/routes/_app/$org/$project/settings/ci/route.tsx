import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/$project/settings/ci")({
  staticData: { crumb: "CI" },
});
