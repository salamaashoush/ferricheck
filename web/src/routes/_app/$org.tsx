import { Outlet, createFileRoute, notFound, useLocation } from "@tanstack/react-router";
import { createIsomorphicFn } from "@tanstack/react-start";
import { getRequestHeader } from "@tanstack/react-start/server";
import { useEffect, useState } from "react";
import type { CSSProperties } from "react";
import { orgQuery, projectsQuery } from "#/api/queries";
import { useLiveEvents } from "#/hooks/use-live-events";
import { AppSidebar } from "#/components/app/app-sidebar";
import { inSettings } from "#/components/app/settings-nav";
import { ThemeSync } from "#/components/app/theme";
import { TopBar } from "#/components/app/top-bar";
import { SidebarInset, SidebarProvider } from "#/components/ui/sidebar";

// The sidebar keeps its collapsed state in a cookie; reading it while
// rendering on the server keeps a collapsed sidebar from opening and
// closing again as the page hydrates.
const sidebarCookie = createIsomorphicFn()
  .server(() => getRequestHeader("cookie") ?? "")
  .client(() => document.cookie);

export const Route = createFileRoute("/_app/$org")({
  beforeLoad: ({ context, params }) => {
    const membership = context.me.organizations.find((o) => o.slug === params.org);
    if (!membership && !context.me.user.isStaff) throw notFound();
    const sidebarOpen = !/(?:^|;\s*)sidebar_state=false/.test(sidebarCookie());
    return { sidebarOpen };
  },
  // Every page reads the caller's rights from these.
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(orgQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
    ]),
  component: OrgLayout,
});

/** The last page outside settings, where settings' Back returns to. */
function useBackPath(org: string) {
  const pathname = useLocation({ select: (location) => location.pathname });
  const [back, setBack] = useState(`/${org}`);
  useEffect(() => {
    if (!inSettings(pathname, org)) setBack(pathname);
  }, [pathname, org]);
  return inSettings(back, org) ? `/${org}` : back;
}

function OrgLayout() {
  const { org } = Route.useParams();
  const { me, sidebarOpen } = Route.useRouteContext();
  const live = useLiveEvents(org);
  const back = useBackPath(org);
  return (
    <SidebarProvider defaultOpen={sidebarOpen} style={{ "--sidebar-width": "15rem" } as CSSProperties}>
      <ThemeSync saved={me.user.preferences.theme} />
      <a
        href="#main"
        className="sr-only z-(--z-toast) rounded-md bg-background px-3 py-2 focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:ring-2 focus:ring-ring"
      >
        Skip to content
      </a>
      <AppSidebar me={me} org={org} back={back} />
      <SidebarInset className="min-w-0">
        <TopBar org={org} live={live} />
        <div id="main" tabIndex={-1} className="flex-1 outline-none">
          <Outlet />
        </div>
      </SidebarInset>
    </SidebarProvider>
  );
}
