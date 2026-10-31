import { isNotFound, redirect } from "@tanstack/react-router";
import type { ParsedLocation } from "@tanstack/react-router";
import type { QueryClient } from "@tanstack/react-query";
import { ApiError } from "#/api/client";
import type { Schemas } from "#/api/client";
import { projectsQuery, resolveQuery } from "#/api/queries";

/**
 * Loads an object named under a project. When that project does not hold
 * it, asks where it is now and, if the caller reaches it there, sends them
 * to the same page under that project: a link sent before the object moved
 * (an alert, a chat message, CLI output) still arrives. Under a project the
 * caller does not reach, and for anything else, it fails as it would have.
 */
export async function inProject<T>(
  context: { queryClient: QueryClient },
  location: ParsedLocation,
  params: { org: string; project: string },
  object: { kind: Schemas["ObjectKind"]; id: string },
  load: () => Promise<T>,
): Promise<T> {
  try {
    return await load();
  } catch (error) {
    if (!isNotFound(error) && !(error instanceof ApiError && error.status === 404)) throw error;
    // A project the caller does not reach is not found, whatever the path names under it.
    const projects = await context.queryClient.ensureQueryData(projectsQuery(params.org));
    if (!projects.some((p) => p.slug === params.project)) throw error;
    const found = await context.queryClient
      .fetchQuery(resolveQuery(params.org, object.kind, object.id))
      .catch(() => undefined);
    if (!found || found.projectSlug === params.project) throw error;
    const [, org, , ...rest] = location.pathname.split("/");
    throw redirect({
      href: `/${[org, found.projectSlug, ...rest].join("/")}${location.searchStr}${location.hash ? `#${location.hash}` : ""}`,
      replace: true,
    });
  }
}
