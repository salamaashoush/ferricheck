import type { Schemas } from "#/api/client";
import { trailTitle } from "#/lib/navigation";

/** What the trail reads of a matched route. */
export type TrailMatch = {
  id: string;
  routeId: string;
  pathname: string;
  status: string;
  loaderData?: unknown;
  staticData: { crumb?: string; section?: string };
};

export type Crumb = { label: string; to: string; id: string };

/**
 * The page's trail after the project switcher: section, object, sub-page,
 * from the matched routes. A section route names itself in
 * `staticData.crumb` and a detail route returns `{ crumb }` from its
 * loader, so the trail renders on the server with the object's real name.
 * It stops at the first route that did not load, so a page that is not
 * found shows only the segments that resolved.
 */
export function trailOf(matches: readonly TrailMatch[]): Crumb[] {
  const crumbs: Crumb[] = [];
  for (const match of matches) {
    if (match.status === "notFound" || match.status === "error") break;
    const label = (match.loaderData as { crumb?: string } | undefined)?.crumb ?? match.staticData.crumb;
    if (label) crumbs.push({ label, to: match.pathname, id: match.id });
  }
  return crumbs;
}

/** The section the deepest route that loaded belongs to, which the sidebar marks. */
export function sectionOf(matches: readonly TrailMatch[]): string | undefined {
  let section: string | undefined;
  for (const match of matches) {
    if (match.status === "notFound" || match.status === "error") break;
    section = match.staticData.section ?? section;
  }
  return section;
}

/** "Intranet wiki · Checks · Web · Acme": the trail, then the project and the organization. */
export function titleOf(matches: readonly TrailMatch[]): string {
  const org = matches.find((match) => match.routeId === "/_app/$org")?.loaderData as
    | [Schemas["Organization"], Schemas["Project"][]]
    | undefined;
  const project = matches.find((match) => match.routeId === "/_app/$org/$project");
  const projectName =
    project && project.status === "success"
      ? (project.loaderData as { projectName?: string } | undefined)?.projectName
      : undefined;
  return trailTitle(
    trailOf(matches).map((crumb) => crumb.label),
    projectName,
    org?.[0]?.name,
  );
}
