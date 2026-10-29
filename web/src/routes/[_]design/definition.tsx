import { createFileRoute, lazyRouteComponent } from "@tanstack/react-router";

// A live tab of the design reference's detail-page example; the parent answers 404 outside development.
export const Route = createFileRoute("/_design/definition")({
  component: import.meta.env.DEV
    ? lazyRouteComponent(() => import("../-design/tab-panels"), "DefinitionPanel")
    : () => null,
});
