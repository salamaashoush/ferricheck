import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/$project/recordings")({
  staticData: { crumb: "Recordings" },
});
