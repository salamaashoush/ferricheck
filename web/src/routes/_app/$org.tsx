import { Outlet, createFileRoute, notFound } from "@tanstack/react-router";
import type { CSSProperties } from "react";
import { useLiveEvents } from "#/hooks/use-live-events";
import { AppSidebar } from "#/components/app/app-sidebar";
import { TopBar } from "#/components/app/top-bar";
import { SidebarInset, SidebarProvider } from "#/components/ui/sidebar";

export const Route = createFileRoute("/_app/$org")({
  beforeLoad: ({ context, params }) => {
    const membership = context.me.organizations.find((o) => o.slug === params.org);
    if (!membership && !context.me.user.isStaff) throw notFound();
    return { role: membership?.role ?? "viewer" };
  },
  component: OrgLayout,
});

function OrgLayout() {
  const { org } = Route.useParams();
  const { me } = Route.useRouteContext();
  const live = useLiveEvents(org);
  return (
    <SidebarProvider style={{ "--sidebar-width": "14.5rem" } as CSSProperties}>
      <AppSidebar me={me} org={org} />
      <SidebarInset>
        <TopBar org={org} live={live} />
        <div className="flex-1">
          <Outlet />
        </div>
      </SidebarInset>
    </SidebarProvider>
  );
}
