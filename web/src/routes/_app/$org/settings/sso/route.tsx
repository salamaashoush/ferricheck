import { createFileRoute } from "@tanstack/react-router";

export const Route = createFileRoute("/_app/$org/settings/sso")({
  staticData: { crumb: "Single sign-on" },
});
