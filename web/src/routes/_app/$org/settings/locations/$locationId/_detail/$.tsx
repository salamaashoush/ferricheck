import { createFileRoute, notFound } from "@tanstack/react-router";

// An unknown tab of a location that exists: the not-found state in the panel, under the location's own header.
export const Route = createFileRoute("/_app/$org/settings/locations/$locationId/_detail/$")({
  loader: () => {
    throw notFound();
  },
});
