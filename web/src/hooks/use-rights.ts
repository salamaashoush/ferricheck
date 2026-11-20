import { useSuspenseQuery } from "@tanstack/react-query";
import { orgQuery, projectsQuery } from "#/api/queries";
import type { Schemas } from "#/api/client";
import { findProject } from "#/lib/projects";
import { mintsTunnelKeys } from "#/lib/tunnels";
import type { Rights } from "#/lib/navigation";

export type OrgAction = Schemas["OrgAction"];
export type ProjectAction = Schemas["ProjectAction"];

/**
 * What the caller may do, as the API says: `can` on the organization and
 * on each project it reaches. Pages never decide rights from roles, so a
 * button shows exactly when its request would be allowed.
 */
/** A project action, or making a tunnel's keys, which takes more than its action. */
export type ProjectRight = ProjectAction | "tunnels.keys";

function holds(project: Schemas["Project"] | undefined, right: ProjectRight): boolean {
  if (right === "tunnels.keys") return mintsTunnelKeys(project);
  return project?.can.includes(right) ?? false;
}

export function useRights(org: string) {
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  return {
    /** An action across the organization. */
    org: (action: OrgAction) => organization.can.includes(action),
    /** An action in one project, named by slug or id; nothing in a project the caller does not reach. */
    project: (project: string | null | undefined, right: ProjectRight) => holds(findProject(projects, project), right),
    /** The projects in which the caller may take `right`. */
    projectsWhere: (right: ProjectRight) => projects.filter((p) => holds(p, right)),
  };
}

/**
 * What the navigation's gates (`lib/navigation.ts`) read: the organization's
 * actions, the actions in `project` when the page is in one, and whether
 * the caller is more than a guest.
 */
export function useGateRights(org: string, project?: string | null): Rights {
  const can = useRights(org);
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  return {
    org: (action) => can.org(action as OrgAction),
    project: (action) => (project ? can.project(project, action as ProjectAction) : false),
    member: organization.role !== "guest",
  };
}
