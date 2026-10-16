import { Outlet, createFileRoute, notFound } from "@tanstack/react-router";
import { useLiveEvents } from "#/hooks/use-live-events";
import { AppSidebar } from "#/components/app/app-sidebar";
import { CommandMenu } from "#/components/app/command-menu";
import { Separator } from "#/components/ui/separator";
import { SidebarInset, SidebarProvider, SidebarTrigger } from "#/components/ui/sidebar";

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
  useLiveEvents(org);
  return (
    <SidebarProvider>
      <AppSidebar me={me} org={org} />
      <SidebarInset>
        <header className="sticky top-0 z-10 flex h-14 shrink-0 items-center gap-2 border-b bg-background/80 px-4 backdrop-blur">
          <SidebarTrigger className="-ml-1" />
          <Separator orientation="vertical" className="mr-2 data-[orientation=vertical]:h-4" />
          <div className="ml-auto">
            <CommandMenu org={org} />
          </div>
        </header>
        <Outlet />
      </SidebarInset>
    </SidebarProvider>
  );
}
