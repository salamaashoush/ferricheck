import { createFileRoute, notFound } from "@tanstack/react-router";

// An unknown tab of the Incidents section: the not-found state under the section's header.
export const Route = createFileRoute("/_app/$org/incidents/_list/$")({
  loader: () => {
    throw notFound();
  },
});
