import { Outlet, createFileRoute, notFound } from "@tanstack/react-router";
import { projectsQuery } from "#/api/queries";

export const Route = createFileRoute("/_app/$org/$project")({
  loader: async ({ context, params }) => {
    const projects = await context.queryClient.ensureQueryData(projectsQuery(params.org));
    if (!projects.some((p) => p.slug === params.project)) throw notFound();
  },
  component: Outlet,
});
