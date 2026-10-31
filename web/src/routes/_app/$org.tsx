import { Outlet, createFileRoute, notFound, useLocation, useParams } from "@tanstack/react-router";
import { createIsomorphicFn } from "@tanstack/react-start";
import { getRequestHeader } from "@tanstack/react-start/server";
import { useEffect, useState } from "react";
import type { CSSProperties } from "react";
import { useSuspenseQuery } from "@tanstack/react-query";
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
const cookies = createIsomorphicFn()
  .server(() => getRequestHeader("cookie") ?? "")
  .client(() => document.cookie);

// The project last opened in each organization, so the organization's own
// pages and its bare URL know which project the sidebar is about.
const projectCookie = (org: string) => `project_${org}`;

function cookie(all: string, name: string) {
  const found = all.split(/;\s*/).find((part) => part.startsWith(`${name}=`));
  return found ? decodeURIComponent(found.slice(name.length + 1)) : undefined;
}

export const Route = createFileRoute("/_app/$org")({
  beforeLoad: ({ context, params }) => {
    const membership = context.me.organizations.find((o) => o.slug === params.org);
    if (!membership && !context.me.user.isStaff) throw notFound();
    const all = cookies();
    const sidebarOpen = cookie(all, "sidebar_state") !== "false";
    return { sidebarOpen, lastProject: cookie(all, projectCookie(params.org)) };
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

/** The project the sidebar is about: the one in the URL, else the last one opened, else the first. */
function useCurrentProject(org: string, last: string | undefined) {
  const inPath = useParams({ strict: false, select: (params) => params.project });
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const [remembered, setRemembered] = useState(last);
  useEffect(() => {
    if (!inPath) return;
    setRemembered(inPath);
    document.cookie = `${projectCookie(org)}=${encodeURIComponent(inPath)}; path=/; max-age=31536000; samesite=lax`;
  }, [org, inPath]);
  const slug = inPath ?? remembered;
  return projects.find((p) => p.slug === slug) ?? projects[0];
}

function OrgLayout() {
  const { org } = Route.useParams();
  const { me, sidebarOpen, lastProject } = Route.useRouteContext();
  const live = useLiveEvents(org);
  const back = useBackPath(org);
  const project = useCurrentProject(org, lastProject);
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
        <div id="main" tabIndex={-1} className="flex-1 outline-none">
          <Outlet />
        </div>
      </SidebarInset>
    </SidebarProvider>
  );
}
