import { createIsomorphicFn } from "@tanstack/react-start";
import { getRequestHeader } from "@tanstack/react-start/server";

/**
 * The host of a status page's own domain when the request came in on one,
 * rather than on the app's own address (`FERRICHECK_PUBLIC_URL`). A name
 * without a dot, or an address, is never a page's domain, so the app keeps
 * answering at localhost and 127.0.0.1 whatever the setting says.
 */
export const customHost = createIsomorphicFn()
  .server(() => {
    const own = process.env.FERRICHECK_PUBLIC_URL?.trim();
    const host = (getRequestHeader("x-forwarded-host") ?? getRequestHeader("host"))?.split(",")[0]?.trim();
    if (!own || !host) return undefined;
    const name = host.replace(/:\d+$/, "").toLowerCase();
    if (!name.includes(".") || /^[\d.]+$/.test(name) || name.startsWith("[")) return undefined;
    return new URL(own).hostname.toLowerCase() === name ? undefined : name;
  })
  // The server marks the document it renders for a custom domain, in the root route.
  .client(() => document.documentElement.dataset.statusHost || undefined);

/** Where a custom domain's routes live in the app: `/history` there is `/status/~<host>/history` here. */
export const customPrefix = (host: string) => `/status/~${host}`;
