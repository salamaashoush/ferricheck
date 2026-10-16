import { Link, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Activity,
  BookOpen,
  Building2,
  CalendarClock,
  ChevronsUpDown,
  CircleAlert,
  Gauge,
  KeyRound,
  ListChecks,
  LogOut,
  MapPin,
  Megaphone,
  Monitor,
  Moon,
  Plus,
  ScrollText,
  Settings,
  Shield,
  Sparkles,
  Sun,
  User,
  Users,
  Bell,
  Lock,
  BarChart3,
} from "lucide-react";
import { useTheme } from "next-themes";
import type { ComponentType } from "react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { overviewQuery } from "#/api/queries";
import { Logo } from "#/components/app/brand";
import { Avatar, AvatarFallback } from "#/components/ui/avatar";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarHeader,
  SidebarMenu,
  SidebarMenuBadge,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarRail,
} from "#/components/ui/sidebar";

type Item = {
  to: string;
  label: string;
  icon: ComponentType<{ className?: string }>;
  exact?: boolean;
};

const MONITOR: Item[] = [
  { to: "/$org", label: "Overview", icon: Gauge, exact: true },
  { to: "/$org/checks", label: "Checks", icon: ListChecks },
  { to: "/$org/incidents", label: "Incidents", icon: CircleAlert },
  { to: "/$org/runs", label: "Runs", icon: Activity },
  { to: "/$org/drafts", label: "AI drafts", icon: Sparkles },
];

const COMMUNICATE: Item[] = [
  { to: "/$org/status-pages", label: "Status pages", icon: Megaphone },
  { to: "/$org/maintenance", label: "Maintenance", icon: CalendarClock },
];

const SETTINGS: Item[] = [
  { to: "/$org/settings", label: "General", icon: Settings, exact: true },
  { to: "/$org/settings/members", label: "Members", icon: Users },
  { to: "/$org/settings/alerts", label: "Alerts", icon: Bell },
  { to: "/$org/settings/locations", label: "Locations", icon: MapPin },
  { to: "/$org/settings/secrets", label: "Secrets", icon: Lock },
  { to: "/$org/settings/api-keys", label: "API keys", icon: KeyRound },
  { to: "/$org/settings/usage", label: "Usage", icon: BarChart3 },
  { to: "/$org/settings/audit", label: "Audit log", icon: ScrollText },
];

function NavGroup({
  label,
  items,
  org,
  badges,
}: {
  label: string;
  items: Item[];
  org: string;
  badges?: Record<string, number>;
}) {
  return (
    <SidebarGroup>
      <SidebarGroupLabel>{label}</SidebarGroupLabel>
      <SidebarGroupContent>
        <SidebarMenu>
          {items.map((item) => (
            <SidebarMenuItem key={item.to}>
              <SidebarMenuButton asChild tooltip={item.label}>
                <Link
                  to={item.to}
                  params={{ org }}
                  activeOptions={{ exact: item.exact }}
                  activeProps={{ "data-active": true }}
                >
                  <item.icon />
                  <span>{item.label}</span>
                </Link>
              </SidebarMenuButton>
              {badges?.[item.to] ? (
                <SidebarMenuBadge className="text-destructive">{badges[item.to]}</SidebarMenuBadge>
              ) : null}
            </SidebarMenuItem>
          ))}
        </SidebarMenu>
      </SidebarGroupContent>
    </SidebarGroup>
  );
}

function OrgSwitcher({ me, org }: { me: Schemas["Me"]; org: string }) {
  const navigate = useNavigate();
  const current = me.organizations.find((o) => o.slug === org);
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <SidebarMenuButton size="lg" className="data-[state=open]:bg-sidebar-accent">
          <Logo className="size-8" />
          <div className="grid flex-1 text-left text-sm leading-tight">
            <span className="truncate font-semibold">{current?.name ?? org}</span>
            <span className="truncate text-xs text-muted-foreground capitalize">{current?.plan ?? "free"} plan</span>
          </div>
          <ChevronsUpDown className="ml-auto" />
        </SidebarMenuButton>
      </DropdownMenuTrigger>
      <DropdownMenuContent className="w-(--radix-dropdown-menu-trigger-width) min-w-56" align="start">
        <DropdownMenuLabel className="text-xs text-muted-foreground">Organizations</DropdownMenuLabel>
        {me.organizations.map((o) => (
          <DropdownMenuItem key={o.id} onSelect={() => navigate({ to: "/$org", params: { org: o.slug } })}>
            <Building2 />
            {o.name}
          </DropdownMenuItem>
        ))}
        <DropdownMenuSeparator />
        <DropdownMenuItem onSelect={() => navigate({ to: "/onboarding" })}>
          <Plus />
          New organization
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function UserMenu({ me, org }: { me: Schemas["Me"]; org: string }) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const { theme, setTheme } = useTheme();
  const initials = me.user.name
    .split(/\s+/)
    .map((part) => part[0])
    .join("")
    .slice(0, 2)
    .toUpperCase();
  const signOut = async () => {
    await unwrap(api.POST("/api/v1/auth/logout"));
    queryClient.clear();
    await navigate({ to: "/login" });
  };
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <SidebarMenuButton size="lg">
          <Avatar className="size-8 rounded-lg">
            <AvatarFallback className="rounded-lg">{initials}</AvatarFallback>
          </Avatar>
          <div className="grid flex-1 text-left text-sm leading-tight">
            <span className="truncate font-medium">{me.user.name}</span>
            <span className="truncate text-xs text-muted-foreground">{me.user.email}</span>
          </div>
          <ChevronsUpDown className="ml-auto" />
        </SidebarMenuButton>
      </DropdownMenuTrigger>
      <DropdownMenuContent className="w-(--radix-dropdown-menu-trigger-width) min-w-56" side="top" align="start">
        <DropdownMenuItem onSelect={() => navigate({ to: "/$org/account", params: { org } })}>
          <User />
          Account
        </DropdownMenuItem>
        <DropdownMenuSub>
          <DropdownMenuSubTrigger>
            <Sun />
            Theme
          </DropdownMenuSubTrigger>
          <DropdownMenuSubContent>
            <DropdownMenuRadioGroup value={theme} onValueChange={setTheme}>
              <DropdownMenuRadioItem value="light">
                <Sun /> Light
              </DropdownMenuRadioItem>
              <DropdownMenuRadioItem value="dark">
                <Moon /> Dark
              </DropdownMenuRadioItem>
              <DropdownMenuRadioItem value="system">
                <Monitor /> System
              </DropdownMenuRadioItem>
            </DropdownMenuRadioGroup>
          </DropdownMenuSubContent>
        </DropdownMenuSub>
        {me.user.isStaff && (
          <DropdownMenuItem onSelect={() => navigate({ to: "/$org/admin", params: { org } })}>
            <Shield />
            Admin
          </DropdownMenuItem>
        )}
        <DropdownMenuItem asChild>
          <a href="/api/docs" target="_blank" rel="noreferrer">
            <BookOpen />
            API reference
          </a>
        </DropdownMenuItem>
        <DropdownMenuSeparator />
        <DropdownMenuItem onSelect={() => void signOut()}>
          <LogOut />
          Sign out
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

export function AppSidebar({ me, org }: { me: Schemas["Me"]; org: string }) {
  const open = useQuery({ ...overviewQuery(org), select: (data) => data.openIncidents });
  return (
    <Sidebar collapsible="icon">
      <SidebarHeader>
        <SidebarMenu>
          <SidebarMenuItem>
            <OrgSwitcher me={me} org={org} />
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarHeader>
      <SidebarContent>
        <NavGroup label="Monitor" items={MONITOR} org={org} badges={{ "/$org/incidents": open.data ?? 0 }} />
        <NavGroup label="Communicate" items={COMMUNICATE} org={org} />
        <NavGroup label="Settings" items={SETTINGS} org={org} />
      </SidebarContent>
      <SidebarFooter>
        <SidebarMenu>
          <SidebarMenuItem>
            <UserMenu me={me} org={org} />
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarFooter>
      <SidebarRail />
    </Sidebar>
  );
}
