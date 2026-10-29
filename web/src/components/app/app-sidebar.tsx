import { Link, useLocation, useNavigate } from "@tanstack/react-router";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Activity,
  BookOpen,
  CalendarClock,
  Check,
  ChevronRight,
  ChevronsUpDown,
  CircleAlert,
  FileChartColumn,
  FlaskConical,
  Gauge,
  ListChecks,
  LogOut,
  Megaphone,
  Monitor,
  MonitorPlay,
  Moon,
  Plus,
  Settings,
  Shield,
  Sparkles,
  Sun,
  User,
} from "lucide-react";
import type { ComponentType } from "react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { overviewQuery } from "#/api/queries";
import { CommandMenu } from "#/components/app/command-menu";
import { SettingsMenu, inSettings } from "#/components/app/settings-nav";
import { THEMES, useThemePreference } from "#/components/app/theme";
import type { ThemeChoice } from "#/components/app/theme";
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

const GROUPS: { label: string; items: Item[] }[] = [
  {
    label: "Monitor",
    items: [
      { to: "/$org", label: "Overview", icon: Gauge, exact: true },
      { to: "/$org/checks", label: "Checks", icon: ListChecks },
      { to: "/$org/incidents", label: "Incidents", icon: CircleAlert },
      { to: "/$org/runs", label: "Runs", icon: Activity },
      { to: "/$org/reports", label: "Reports", icon: FileChartColumn },
    ],
  },
  {
    label: "Test",
    items: [
      { to: "/$org/suites", label: "Suites", icon: FlaskConical },
      { to: "/$org/sessions", label: "Sessions", icon: MonitorPlay },
      { to: "/$org/drafts", label: "AI drafts", icon: Sparkles },
    ],
  },
  {
    label: "Communicate",
    items: [
      { to: "/$org/status-pages", label: "Status pages", icon: Megaphone },
      { to: "/$org/maintenance", label: "Maintenance", icon: CalendarClock },
    ],
  },
];

const THEME_ICON = { system: Monitor, light: Sun, dark: Moon } as const;

export function initials(name: string) {
  return name
    .split(/\s+/)
    .map((part) => part[0])
    .join("")
    .slice(0, 2)
    .toUpperCase();
}

function planLabel(plan: string | undefined) {
  const name = plan ?? "free";
  return `${name.charAt(0).toUpperCase()}${name.slice(1)} plan`;
}

function MainMenu({ org }: { org: string }) {
  const open = useQuery({ ...overviewQuery(org), select: (data) => data.openIncidents });
  const badges: Record<string, number> = { "/$org/incidents": open.data ?? 0 };
  return (
    <>
      {GROUPS.map((group) => (
        <SidebarGroup key={group.label} className="py-1">
          <SidebarGroupLabel>{group.label}</SidebarGroupLabel>
          <SidebarGroupContent>
            <SidebarMenu>
              {group.items.map((item) => (
                <SidebarMenuItem key={item.to}>
                  <SidebarMenuButton asChild tooltip={item.label} className="h-9">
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
                  {badges[item.to] ? (
                    <SidebarMenuBadge className="top-2 text-bad-foreground tabular-nums">
                      <span className="sr-only">Open incidents: </span>
                      {badges[item.to]}
                    </SidebarMenuBadge>
                  ) : null}
                </SidebarMenuItem>
              ))}
            </SidebarMenu>
          </SidebarGroupContent>
        </SidebarGroup>
      ))}
      <SidebarGroup className="mt-auto py-1">
        <SidebarMenu>
          <SidebarMenuItem>
            <SidebarMenuButton asChild tooltip="Settings" className="h-9">
              <Link to="/$org/settings" params={{ org }}>
                <Settings />
                <span className="flex-1">Settings</span>
                <ChevronRight aria-hidden className="text-faint" />
              </Link>
            </SidebarMenuButton>
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarGroup>
    </>
  );
}

function OrgSwitcher({ me, org }: { me: Schemas["Me"]; org: string }) {
  const navigate = useNavigate();
  const current = me.organizations.find((o) => o.slug === org);
  const name = current?.name ?? org;
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <SidebarMenuButton
          size="lg"
          className="h-11 data-[state=open]:bg-sidebar-accent"
          aria-label={`${name}, switch organization`}
        >
          <span
            aria-hidden
            className="flex size-7 shrink-0 items-center justify-center rounded-md bg-primary type-label text-primary-foreground"
          >
            {initials(name).slice(0, 1)}
          </span>
          <span className="grid flex-1 text-left leading-tight">
            <span className="truncate font-medium">{name}</span>
            <span className="truncate type-meta text-muted-foreground">{planLabel(current?.plan)}</span>
          </span>
          <ChevronsUpDown className="ml-auto text-faint" />
        </SidebarMenuButton>
      </DropdownMenuTrigger>
      <DropdownMenuContent className="w-(--radix-dropdown-menu-trigger-width) min-w-60" align="start">
        <DropdownMenuLabel className="type-label text-faint">Organizations</DropdownMenuLabel>
        {me.organizations.map((o) => (
          <DropdownMenuItem key={o.id} onSelect={() => navigate({ to: "/$org", params: { org: o.slug } })}>
            <span
              aria-hidden
              className="flex size-5 items-center justify-center rounded-sm bg-muted type-label text-muted-foreground"
            >
              {initials(o.name).slice(0, 1)}
            </span>
            <span className="flex-1 truncate">{o.name}</span>
            {o.slug === org && <Check aria-label="Current" />}
          </DropdownMenuItem>
        ))}
        <DropdownMenuSeparator />
        <DropdownMenuItem onSelect={() => navigate({ to: "/$org/settings", params: { org } })}>
          <Settings />
          Organization settings
        </DropdownMenuItem>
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
  const { theme, setTheme } = useThemePreference();
  const signOut = async () => {
    await unwrap(api.POST("/api/v1/auth/logout"));
    queryClient.clear();
    await navigate({ to: "/login" });
  };
  const ThemeIcon = THEME_ICON[theme];
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <SidebarMenuButton size="lg" className="h-11" aria-label={`${me.user.name}, account menu`}>
          <Avatar className="size-7">
            <AvatarFallback className="type-label">{initials(me.user.name)}</AvatarFallback>
          </Avatar>
          <span className="grid flex-1 text-left leading-tight">
            <span className="truncate font-medium">{me.user.name}</span>
            <span className="truncate type-meta text-muted-foreground">{me.user.email}</span>
          </span>
          <ChevronsUpDown className="ml-auto text-faint" />
        </SidebarMenuButton>
      </DropdownMenuTrigger>
      <DropdownMenuContent className="w-(--radix-dropdown-menu-trigger-width) min-w-60" side="top" align="start">
        <DropdownMenuItem onSelect={() => navigate({ to: "/$org/account", params: { org } })}>
          <User />
          Account settings
        </DropdownMenuItem>
        <DropdownMenuSub>
          <DropdownMenuSubTrigger>
            <ThemeIcon />
            Theme
          </DropdownMenuSubTrigger>
          <DropdownMenuSubContent>
            <DropdownMenuRadioGroup value={theme} onValueChange={(value) => setTheme(value as ThemeChoice)}>
              {THEMES.map((option) => {
                const Icon = THEME_ICON[option.value];
                return (
                  <DropdownMenuRadioItem key={option.value} value={option.value}>
                    <Icon /> {option.label}
                  </DropdownMenuRadioItem>
                );
              })}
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

/**
 * The app's one navigation. Inside settings its content becomes the settings
 * menu with a way back, rather than a second menu beside this one.
 */
export function AppSidebar({ me, org, back }: { me: Schemas["Me"]; org: string; back: string }) {
  const pathname = useLocation({ select: (location) => location.pathname });
  const settings = inSettings(pathname, org);
  return (
    <Sidebar collapsible="icon" aria-label={settings ? "Settings" : "Main"}>
      <SidebarHeader className="h-14 justify-center border-b py-0">
        <SidebarMenu>
          <SidebarMenuItem>
            <OrgSwitcher me={me} org={org} />
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarHeader>
      <SidebarContent>
        <SidebarGroup className="pb-0">
          <SidebarMenu>
            <SidebarMenuItem>
              <CommandMenu org={org} />
            </SidebarMenuItem>
          </SidebarMenu>
        </SidebarGroup>
        {settings ? <SettingsMenu org={org} back={back} /> : <MainMenu org={org} />}
      </SidebarContent>
      <SidebarFooter className="border-t">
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
