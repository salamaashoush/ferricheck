import { createFileRoute, notFound } from "@tanstack/react-router";

// A tab Alerts does not have here: the not-found state in the panel, under the section's header.
export const Route = createFileRoute("/_app/$org/alerts/$")({
  loader: () => {
    throw notFound();
  },
});
