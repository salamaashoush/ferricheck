import { Outlet, createFileRoute } from "@tanstack/react-router";

// The section's tabs sit under `_tabs`, inside its header; the pages of one
// channel, policy or schedule sit beside them with headers of their own.
export const Route = createFileRoute("/_app/$org/$project/alerts")({
  staticData: { crumb: "Alerts", section: "alerts" },
  component: Outlet,
});
