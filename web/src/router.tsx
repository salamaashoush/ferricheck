import { createRouter as createTanStackRouter } from "@tanstack/react-router";
import { routeTree } from "./routeTree.gen";

import { setupRouterSsrQueryIntegration } from "@tanstack/react-router-ssr-query";
import { getContext } from "./integrations/tanstack-query/root-provider";
import { NotFound, RouteError } from "./components/app/route-states";
import { customHost, customPrefix } from "./lib/custom-host";
import { installReadersClock } from "./lib/clock";

/**
 * On a status page's own domain the page answers at the root: `/history`
 * there is the app's `/status/~<host>/history`, and links map back. The API
 * resolves `~<host>` to the page, so nothing is looked up here.
 */
function hostRewrite() {
  const host = customHost();
  if (!host) return undefined;
  const prefix = customPrefix(host);
  return {
    input: ({ url }: { url: URL }) => {
      if (url.pathname.startsWith(prefix)) return undefined;
      url.pathname = url.pathname === "/" ? prefix : `${prefix}${url.pathname}`;
      return url;
    },
    output: ({ url }: { url: URL }) => {
      if (!url.pathname.startsWith(prefix)) return undefined;
      url.pathname = url.pathname.slice(prefix.length) || "/";
      return url;
    },
  };
}

export function getRouter() {
  installReadersClock();
  const context = getContext();

  const router = createTanStackRouter({
    routeTree,
    context,
    scrollRestoration: true,
    defaultPreload: "intent",
    defaultPreloadStaleTime: 0,
    defaultNotFoundComponent: NotFound,
    defaultPendingMs: 200,
    defaultPendingMinMs: 300,
    defaultErrorComponent: RouteError,
    rewrite: hostRewrite(),
  });

  setupRouterSsrQueryIntegration({ router, queryClient: context.queryClient });

  return router;
}

declare module "@tanstack/react-router" {
  interface Register {
    router: ReturnType<typeof getRouter>;
  }
  interface StaticDataRouteOption {
    /** The route's name in the top bar's breadcrumb. */
    crumb?: string;
    /** The sidebar entry the route and every route below it belong to. */
    section?: import("./lib/navigation").SectionKey;
  }
}
