import { createFileRoute, redirect } from "@tanstack/react-router";
import { z } from "zod";
import { projectsQuery } from "#/api/queries";
import { lastOrganization } from "#/lib/session";

/**
 * A link from the docs into the product, which cannot know the reader's
 * organization or project: `/go/to?path=/[org]/[project]/checks/new` fills
 * them with the organization the person had open last and the project they
 * opened last in it. Signing in comes first, as for any page of the app.
 */
export const Route = createFileRoute("/_app/go/to")({
  validateSearch: z.object({ path: z.string().default("/") }),
  beforeLoad: async ({ context, search }) => {
    const path = search.path.startsWith("/") && !search.path.startsWith("//") ? search.path : "/";
    const org = lastOrganization(context.me);
    if (!org) throw redirect({ to: "/onboarding" });
    let filled = path.replaceAll("[org]", encodeURIComponent(org));
    if (filled.includes("[project]")) {
      const projects = (await context.queryClient.ensureQueryData(projectsQuery(org))).filter((p) => !p.archivedAt);
      const visited = [...projects].sort((a, b) => (b.visitedAt ?? "").localeCompare(a.visitedAt ?? ""));
      const project = visited[0];
      // With no project to fill in, the organization's projects are where one is made.
      if (!project) throw redirect({ to: "/$org", params: { org } });
      filled = filled.replaceAll("[project]", encodeURIComponent(project.slug));
    }
    throw redirect({ href: filled });
  },
});
