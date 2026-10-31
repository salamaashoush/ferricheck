import type { QueryClient } from "@tanstack/react-query";
import { createIsomorphicFn } from "@tanstack/react-start";
import { getRequestHeader } from "@tanstack/react-start/server";
import { meQuery } from "#/api/queries";
import type { Schemas } from "#/api/client";

const cookies = createIsomorphicFn()
  .server(() => getRequestHeader("cookie") ?? "")
  .client(() => document.cookie);

/** A cookie of the request on the server, or of the document in the browser. */
export function cookie(name: string): string | undefined {
  const found = cookies()
    .split(/;\s*/)
    .find((part) => part.startsWith(`${name}=`));
  return found ? decodeURIComponent(found.slice(name.length + 1)) : undefined;
}

// The page each browser last showed, and whose it was, so signing in again
// lands there, and another person signing in on the same browser does not.
const LAST_PAGE = "last_page";

export function rememberPath(user: string, href: string) {
  document.cookie = `${LAST_PAGE}=${encodeURIComponent(`${user} ${href}`)}; path=/; max-age=31536000; samesite=lax`;
}

function lastPage(me: Schemas["Me"]): string | undefined {
  const [user, href] = cookie(LAST_PAGE)?.split(" ") ?? [];
  if (user !== me.user.id || !href?.startsWith("/") || href.startsWith("//")) return undefined;
  const org = href.split(/[/?#]/)[1];
  return me.organizations.some((o) => o.slug === org) ? href : undefined;
}

/** The organization a person had open last, or their first; none for someone in none. */
export function lastOrganization(me: Schemas["Me"]): string | undefined {
  const org = lastPage(me)?.split(/[/?#]/)[1];
  return org ?? me.organizations[0]?.slug;
}

/** Where a signed-in person lands: back where they were headed, the last
 * page they had open, their first organization, or onboarding when they
 * have none. */
export function landing(me: Schemas["Me"], redirect?: string): string {
  if (redirect?.startsWith("/") && !redirect.startsWith("//")) return redirect;
  const last = lastPage(me);
  if (last) return last;
  const first = me.organizations[0];
  return first ? `/${first.slug}` : "/onboarding";
}

export function remember(queryClient: QueryClient, me: Schemas["Me"]) {
  queryClient.setQueryData(meQuery.queryKey, me);
}
