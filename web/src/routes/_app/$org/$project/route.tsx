import { Outlet, createFileRoute, notFound, redirect } from "@tanstack/react-router";
import { useQueryClient } from "@tanstack/react-query";
import { useEffect } from "react";
import { api } from "#/api/client";
import type { Schemas } from "#/api/client";
import { projectsQuery } from "#/api/queries";
import { findProject } from "#/lib/projects";

export const Route = createFileRoute("/_app/$org/$project")({
  loader: async ({ context, params, location }) => {
    const projects = await context.queryClient.ensureQueryData(projectsQuery(params.org));
    const project = findProject(projects, params.project);
    if (!project) throw notFound();
    if (project.slug !== params.project) {
      // A slug the project had before: the same page under the one it has now.
      const rest = location.href.slice(`/${params.org}/${params.project}`.length);
      throw redirect({ href: `/${params.org}/${project.slug}${rest}`, replace: true });
    }
    return { projectName: project.name };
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
