import { createFileRoute, notFound } from "@tanstack/react-router";

// A tab Suites does not have: the not-found state in the panel, under the section's header.
export const Route = createFileRoute("/_app/$org/suites/$")({
  loader: () => {
    throw notFound();
  },
});
