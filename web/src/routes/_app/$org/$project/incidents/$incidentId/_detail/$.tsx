import { createFileRoute, notFound } from "@tanstack/react-router";

// An unknown tab of an incident that exists: the not-found state in the panel, under the incident's own header.
export const Route = createFileRoute("/_app/$org/$project/incidents/$incidentId/_detail/$")({
  loader: () => {
    throw notFound();
  },
});
