import { useSuspenseQuery } from "@tanstack/react-query";
import { orgQuery, projectsQuery } from "#/api/queries";
import type { Schemas } from "#/api/client";
import { findProject } from "#/lib/projects";

export type OrgAction = Schemas["OrgAction"];
export type ProjectAction = Schemas["ProjectAction"];

/**
 * What the caller may do, as the API says: `can` on the organization and
 * on each project it reaches. Pages never decide rights from roles, so a
 * button shows exactly when its request would be allowed.
 */
export function useRights(org: string) {
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  return {
    /** An action across the organization. */
    org: (action: OrgAction) => organization.can.includes(action),
    /** An action in one project, named by slug or id; nothing in a project the caller does not reach. */
    project: (project: string | null | undefined, action: ProjectAction) =>
      findProject(projects, project)?.can.includes(action) ?? false,
    /** The projects in which the caller may take `action`. */
    projectsWhere: (action: ProjectAction) => projects.filter((p) => p.can.includes(action)),
  };
}
