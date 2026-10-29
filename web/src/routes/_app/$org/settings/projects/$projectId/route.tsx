import { Outlet, createFileRoute, notFound } from "@tanstack/react-router";
import { projectsQuery } from "#/api/queries";

export const Route = createFileRoute("/_app/$org/settings/projects/$projectId")({
  loader: async ({ context, params }) => {
    const projects = await context.queryClient.ensureQueryData(projectsQuery(params.org));
    const project = projects.find((p) => p.id === params.projectId);
    if (!project) throw notFound();
    return { crumb: project.name };
  },
  component: Outlet,
});
