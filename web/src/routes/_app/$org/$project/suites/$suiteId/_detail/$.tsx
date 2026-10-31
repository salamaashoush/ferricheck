import { createFileRoute, notFound } from "@tanstack/react-router";

// An unknown tab of a suite that exists: the not-found state in the panel, under the suite's header.
export const Route = createFileRoute("/_app/$org/$project/suites/$suiteId/_detail/$")({
  loader: () => {
    throw notFound();
  },
});
