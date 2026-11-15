import { createContext, useContext, useEffect, useState } from "react";
import type { ReactNode } from "react";
import { DEFAULT_VALUES } from "#/docs/values";
import type { ValueName } from "#/docs/values";
import { cookie } from "#/lib/session";

export type DocsValues = Record<ValueName, string>;

const Values = createContext<DocsValues>(DEFAULT_VALUES);

/** The values a page's snippets show: the defaults until the browser knows the reader's own. */
export function useDocsValues(): DocsValues {
  return useContext(Values);
}

/** The project a person opened last in `org`, from the projects the API answers. */
function lastProject(projects: { slug: string; visitedAt?: string | null; archivedAt?: string | null }[]) {
  const live = projects.filter((p) => !p.archivedAt);
  const visited = live.filter((p) => p.visitedAt).sort((a, b) => b.visitedAt!.localeCompare(a.visitedAt!));
  return (visited[0] ?? live[0])?.slug;
}

/**
 * Renders with the defaults, as the server did, then swaps in this
 * install's origin and, for someone signed in, the organization and project
 * they had open last. Only someone the app remembered a page for is asked
 * about (`last_page`), so a signed-out reader's browser makes no request
 * the API refuses.
 */
export function DocsValuesProvider({ children }: { children: ReactNode }) {
  const [values, setValues] = useState<DocsValues>(DEFAULT_VALUES);
  useEffect(() => {
    const origin = window.location.origin;
    setValues((current) => ({ ...current, origin }));
    const remembered = cookie("last_page")?.split(" ")[1];
    const org = remembered?.split(/[/?#]/)[1];
    if (!org) return;
    const controller = new AbortController();
    void fetch(`/api/v1/orgs/${encodeURIComponent(org)}/projects?limit=200`, { signal: controller.signal })
      .then((response) => (response.ok ? response.json() : undefined))
      .then((page: { items: Parameters<typeof lastProject>[0] } | undefined) => {
        const project = page && lastProject(page.items);
        if (project) setValues({ origin, org, project });
      })
      .catch(() => {});
    return () => controller.abort();
  }, []);
  return <Values value={values}>{children}</Values>;
}
