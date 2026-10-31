import { createFileRoute, notFound } from "@tanstack/react-router";

// An unknown tab of a session that exists: the not-found state in the panel, under the session's own header.
export const Route = createFileRoute("/_app/$org/$project/sessions/$sessionId/$")({
  loader: () => {
    throw notFound();
  },
});
