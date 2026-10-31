import { createFileRoute, notFound } from "@tanstack/react-router";

// An unknown tab of a schedule that exists: the not-found state in the panel, under the schedule's own header.
export const Route = createFileRoute("/_app/$org/alerts/on-call/$scheduleId/_detail/$")({
  loader: () => {
    throw notFound();
  },
});
