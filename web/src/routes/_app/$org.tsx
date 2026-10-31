import { Outlet, createFileRoute, notFound, useLocation, useParams } from "@tanstack/react-router";
import { useEffect, useState } from "react";
import type { CSSProperties } from "react";
import { useSuspenseQuery } from "@tanstack/react-query";
import { orgQuery, projectsQuery } from "#/api/queries";
import { useLiveEvents } from "#/hooks/use-live-events";
import { AppSidebar } from "#/components/app/app-sidebar";
import { ArchivedBanner } from "#/components/app/project-lifecycle";
import { settingsOf } from "#/components/app/settings-nav";
import { ThemeSync } from "#/components/app/theme";
import { TopBar } from "#/components/app/top-bar";
import { SidebarInset, SidebarProvider } from "#/components/ui/sidebar";
import { findProject } from "#/lib/projects";
import { cookie, rememberPath } from "#/lib/session";

export const Route = createFileRoute("/_app/$org")({
  beforeLoad: ({ context, params }) => {
    const membership = context.me.organizations.find((o) => o.slug === params.org);
    if (!membership && !context.me.user.isStaff) throw notFound();
    // The sidebar keeps its collapsed state in a cookie; reading it while
    // rendering on the server keeps a collapsed sidebar from opening and
    // closing again as the page hydrates.
    return { sidebarOpen: cookie("sidebar_state") !== "false" };
  },
  // Every page reads the caller's rights from these.
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(orgQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
    ]),
  component: OrgLayout,
});

/**
 * The last page outside settings, where settings' Back returns to. Every
 * page is also remembered as where signing in again lands.
 */
function useBackPath(org: string, user: string) {
  const { pathname, href } = useLocation({ select: (l) => ({ pathname: l.pathname, href: l.href }) });
  const [back, setBack] = useState(`/${org}`);
  useEffect(() => {
    rememberPath(user, href);
    if (!settingsOf(pathname, org)) setBack(href);
  }, [pathname, href, org, user]);
  return settingsOf(new URL(back, "http://x").pathname, org) ? `/${org}` : back;
}

/** The project the page is in, by the path; organization pages are in none. */
function useCurrentProject(org: string) {
  const slug = useParams({ strict: false, select: (params) => params.project });
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  return findProject(projects, slug);
}

function OrgLayout() {
  const { org } = Route.useParams();
  const { me, sidebarOpen } = Route.useRouteContext();
  const live = useLiveEvents(org);
  const back = useBackPath(org, me.user.id);
  const project = useCurrentProject(org);
  return (
    <SidebarProvider defaultOpen={sidebarOpen} style={{ "--sidebar-width": "15rem" } as CSSProperties}>
      <ThemeSync saved={me.user.preferences.theme} />
      <a
        href="#main"
        className="sr-only z-(--z-toast) rounded-md bg-background px-3 py-2 focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:ring-2 focus:ring-ring"
      >
        Skip to content
      </a>
      <AppSidebar me={me} org={org} project={project} back={back} />
      <SidebarInset className="min-w-0">
        <TopBar org={org} project={project?.slug} live={live} />
        {project?.archivedAt && <ArchivedBanner org={org} project={project} />}
        <div id="main" tabIndex={-1} className="flex-1 outline-none">
          <Outlet />
        </div>
      </SidebarInset>
    </SidebarProvider>
  );
}
