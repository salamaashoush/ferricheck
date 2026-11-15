import { createFileRoute, notFound } from "@tanstack/react-router";

// A tab Sessions does not have: the not-found state in the panel, under the section's header.
export const Route = createFileRoute("/_app/$org/sessions/_section/$")({
  loader: () => {
    throw notFound();
  },
});
