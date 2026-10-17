import { createFileRoute, lazyRouteComponent, notFound } from "@tanstack/react-router";

// Development only: production builds answer 404 and never load the page's code.
export const Route = createFileRoute("/_design")({
  beforeLoad: () => {
    if (!import.meta.env.DEV) throw notFound();
  },
  head: () => ({ meta: [{ title: "Design reference · ferricheck" }] }),
  component: import.meta.env.DEV
    ? lazyRouteComponent(() => import("./-design/reference"), "DesignReference")
    : () => null,
});
