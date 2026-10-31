import { createFileRoute, notFound } from "@tanstack/react-router";

// An unknown tab of a suite run that exists: the not-found state in the panel, under the run's own header.
export const Route = createFileRoute("/_app/$org/$project/suites/$suiteId/runs/$runId/_detail/$")({
  loader: () => {
    throw notFound();
  },
});
