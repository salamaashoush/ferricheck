import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/$project/sessions")({
  staticData: { crumb: "Sessions", section: "sessions" },
});
