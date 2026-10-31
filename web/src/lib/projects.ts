import type { Schemas } from "#/api/client";

/**
 * The project a path names: by its slug, its id, or a slug it had before.
 * Right after a rename the path still holds the old slug until the page
 * moves to the new one, and an old link holds it for good.
 */
export function findProject<P extends Pick<Schemas["Project"], "id" | "slug" | "aliases">>(
  projects: P[],
  named: string | null | undefined,
): P | undefined {
  if (!named) return undefined;
  return (
    projects.find((p) => p.slug === named || p.id === named) ??
    projects.find((p) => p.aliases.some((alias) => alias.slug === named))
  );
}
