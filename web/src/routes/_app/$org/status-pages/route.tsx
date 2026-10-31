import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/status-pages")({
  staticData: { crumb: "Status pages", section: "status-pages" },
});
