import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/recordings")({
  staticData: { crumb: "Recordings" },
});
