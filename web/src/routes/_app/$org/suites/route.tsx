import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/suites")({
  staticData: { crumb: "Suites", section: "suites" },
});
