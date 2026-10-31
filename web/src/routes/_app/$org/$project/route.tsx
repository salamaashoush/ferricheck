import { Outlet, createFileRoute, notFound } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import { useEffect } from "react";
import { api } from "#/api/client";
import type { Schemas } from "#/api/client";
import { projectsQuery } from "#/api/queries";

export const Route = createFileRoute("/_app/$org/$project")({
  loader: async ({ context, params }) => {
    const projects = await context.queryClient.ensureQueryData(projectsQuery(params.org));
    const project = projects.find((p) => p.slug === params.project);
    if (!project) throw notFound();
    return { crumb: project.name };
  },
  component: ProjectLayout,
});

/** Records each project opened, for the switcher's Recent list on every device. */
function useVisit(org: string, project: string) {
  const queryClient = useQueryClient();
  useEffect(() => {
    void api
      .PUT("/api/v1/orgs/{org}/projects/{project}/visit", { params: { path: { org, project } } })
      .then(({ response }) => {
        if (!response.ok) return;
        const visitedAt = new Date().toISOString();
        queryClient.setQueryData<Schemas["Project"][]>(projectsQuery(org).queryKey, (projects) =>
          projects?.map((p) => (p.slug === project ? { ...p, visitedAt } : p)),
        );
      });
  }, [org, project, queryClient]);
}

function ProjectLayout() {
  const { org, project } = Route.useParams();
  useVisit(org, project);
  return <Outlet />;
}
