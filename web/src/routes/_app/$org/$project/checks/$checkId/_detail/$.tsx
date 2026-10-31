import { createFileRoute, notFound } from "@tanstack/react-router";

// An unknown tab of a check that exists: the not-found state in the panel, under the check's own header.
export const Route = createFileRoute("/_app/$org/$project/checks/$checkId/_detail/$")({
  loader: () => {
    throw notFound();
  },
});
