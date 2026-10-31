import { createFileRoute, notFound } from "@tanstack/react-router";

// An unknown tab of a status page that exists: the not-found state in the panel, under the page's own header.
export const Route = createFileRoute("/_app/$org/status-pages/$pageId/_detail/$")({
  loader: () => {
    throw notFound();
  },
});
