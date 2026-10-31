import { createFileRoute, notFound } from "@tanstack/react-router";

// An unknown tab of a run that exists: the not-found state in the panel, under the run's own header.
export const Route = createFileRoute("/_app/$org/$project/runs/$runId/$")({
  loader: () => {
    throw notFound();
  },
});
