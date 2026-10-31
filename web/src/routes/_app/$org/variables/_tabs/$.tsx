import { createFileRoute, notFound } from "@tanstack/react-router";

// A tab Variables does not have: the not-found state in the panel, under the section's header.
export const Route = createFileRoute("/_app/$org/variables/_tabs/$")({
  loader: () => {
    throw notFound();
  },
});
