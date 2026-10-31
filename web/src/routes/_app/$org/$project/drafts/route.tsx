import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/$project/drafts")({
  staticData: { crumb: "AI drafts", section: "drafts" },
});
