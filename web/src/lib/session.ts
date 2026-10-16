import type { QueryClient } from "@tanstack/react-query";
import { meQuery } from "#/api/queries";
import type { Schemas } from "#/api/client";

/** Where a signed-in person lands: back where they were headed, their first
 * organization, or onboarding when they have none. */
export function landing(me: Schemas["Me"], redirect?: string): string {
  if (redirect?.startsWith("/") && !redirect.startsWith("//")) return redirect;
  const first = me.organizations[0];
  return first ? `/${first.slug}` : "/onboarding";
}

export function remember(queryClient: QueryClient, me: Schemas["Me"]) {
  queryClient.setQueryData(meQuery.queryKey, me);
}
