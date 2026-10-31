import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/sessions")({
  staticData: { crumb: "Sessions", section: "sessions" },
});
