import { useQuery } from "@tanstack/react-query";
import { useMemo } from "react";
import { checkChoicesQuery, checksByIdQuery } from "#/api/queries";
import type { Schemas } from "#/api/client";

/**
 * What a form picks checks from, in two requests however many checks there
 * are: the page matching `search`, and the checks already `picked`, which
 * stay listed wherever they sort.
 */
export function useCheckChoices({
  org,
  project,
  projects = [],
  search,
  picked = [],
  enabled = true,
}: {
  org: string;
  project: string | null;
  projects?: readonly string[];
  search: string;
  picked?: readonly string[];
  enabled?: boolean;
}) {
  const page = useQuery({ ...checkChoicesQuery(org, project, projects, search), enabled });
  const chosen = useQuery({ ...checksByIdQuery(org, project, projects, picked), enabled });
  const checks = useMemo(() => {
    const listed: Schemas["Check"][] = [...(page.data?.items ?? [])];
    const seen = new Set(listed.map((check) => check.id));
    for (const check of chosen.data ?? []) if (!seen.has(check.id)) listed.push(check);
    return listed;
  }, [page.data, chosen.data]);
  return {
    checks,
    /** More match `search` than are listed. */
    more: Boolean(page.data?.nextCursor),
    counts: page.data?.counts,
    loading: page.isPending,
  };
}
