import { useLocation } from "@tanstack/react-router";
import { useEffect, useState } from "react";
import type { CSSProperties, ReactNode } from "react";
import type { Schemas } from "#/api/client";
import { Announcer, LiveChanges, RouteFocus } from "#/components/app/announcer";
import { AppSidebar } from "#/components/app/app-sidebar";
import { CommandMenu, FindProvider } from "#/components/app/command-menu";
import { ArchivedBanner } from "#/components/app/project-lifecycle";
import { Shortcuts } from "#/components/app/shortcuts";
import { ThemeSync } from "#/components/app/theme";
import { TopBar } from "#/components/app/top-bar";
import { SidebarInset, SidebarProvider, useSidebar } from "#/components/ui/sidebar";
import { Spinner } from "#/components/ui/spinner";
import { useLiveEvents } from "#/hooks/use-live-events";
import { rememberPath } from "#/lib/session";

/** Every page is remembered as where signing in again lands. */
function useRememberPage(user: string) {
  const href = useLocation({ select: (location) => location.href });
  useEffect(() => rememberPath(user, href), [user, href]);
}

/** The sidebar's sheet on a phone closes once a page is chosen in it. */
function CloseSheetOnNavigate() {
  const pathname = useLocation({ select: (location) => location.pathname });
  const { setOpenMobile } = useSidebar();
  useEffect(() => setOpenMobile(false), [pathname, setOpenMobile]);
  return null;
}

/** How long the event stream may be gone before the page says so: a reconnect usually takes a moment. */
const GRACE_MS = 10_000;

/** A strip under the top bar, at every width, once live updates have stopped for a while. */
function Reconnecting({ live }: { live: boolean }) {
  const [lost, setLost] = useState(false);
  useEffect(() => {
    if (live) {
      setLost(false);
      return;
    }
    const timer = setTimeout(() => setLost(true), GRACE_MS);
    return () => clearTimeout(timer);
  }, [live]);
  if (!lost) return null;
  return (
    <div
      role="status"
      className="flex items-center gap-2 border-b bg-warn-subtle px-4 py-1.5 type-meta text-warn-foreground md:px-8"
    >
      <Spinner className="size-3.5 shrink-0" />
      Reconnecting to live updates. Until then, pages show what they had when they opened.
    </div>
  );
}

/**
 * The frame of every page of an organization: the sidebar, the top bar,
 * the archived project's banner, and the page. The account page renders in
 * it too, for the organization last open.
 */
export function AppShell({
  me,
  org,
  project,
  sidebarOpen,
  children,
}: {
  me: Schemas["Me"];
  org: string;
  project?: Schemas["Project"];
  sidebarOpen: boolean;
  children: ReactNode;
}) {
  const live = useLiveEvents(org);
  useRememberPage(me.user.id);
  return (
    <FindProvider>
      <SidebarProvider defaultOpen={sidebarOpen} style={{ "--sidebar-width": "15rem" } as CSSProperties}>
        <ThemeSync saved={me.user.preferences.theme} />
        <CloseSheetOnNavigate />
        <a
          href="#main"
          className="sr-only z-(--z-toast) rounded-md bg-background px-3 py-2 focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:ring-2 focus:ring-ring"
        >
          Skip to content
        </a>
        <AppSidebar me={me} org={org} project={project} />
        <SidebarInset className="min-w-0">
          <TopBar org={org} project={project} live={live} />
          <Reconnecting live={live} />
          {project?.archivedAt && <ArchivedBanner org={org} project={project} />}
          <div id="main" tabIndex={-1} className="flex-1 outline-none">
            {children}
          </div>
        </SidebarInset>
        <CommandMenu org={org} project={project} />
        <Announcer />
        <RouteFocus />
        <LiveChanges org={org} />
        <Shortcuts org={org} project={project?.slug} />
      </SidebarProvider>
    </FindProvider>
  );
}
