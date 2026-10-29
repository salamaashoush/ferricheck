import { createFileRoute, notFound } from "@tanstack/react-router";

// An unknown tab of a runner that exists: the not-found state in the panel, under the runner's own header.
export const Route = createFileRoute("/_app/$org/settings/locations/$locationId/runners/$runnerId/$")({
  loader: () => {
    throw notFound();
  },
});
