import { Link, useLocation, useNavigate } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import {
  Activity,
  ArrowLeftRight,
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
import { orgQuery, projectsQuery } from "#/api/queries";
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
  badge?: "project" | "org";
};

const PROJECT_GROUPS: { label?: string; items: Item[] }[] = [
  {
    items: [
      { to: "/$org/$project", label: "Overview", icon: Gauge, exact: true },
      { to: "/$org/$project/checks", label: "Checks", icon: ListChecks },
      { to: "/$org/$project/incidents", label: "Incidents", icon: CircleAlert, badge: "project" },
      { to: "/$org/$project/runs", label: "Runs", icon: Activity },
      { to: "/$org/$project/maintenance", label: "Maintenance", icon: CalendarClock },
    ],
  },
  {
    label: "Test",
    items: [
      { to: "/$org/$project/suites", label: "Suites", icon: FlaskConical },
      { to: "/$org/$project/sessions", label: "Sessions", icon: MonitorPlay },
      { to: "/$org/$project/drafts", label: "AI drafts", icon: Sparkles },
    ],
  },
];

const ORG_ITEMS: Item[] = [
  { to: "/$org/incidents", label: "All incidents", icon: CircleAlert, badge: "org" },
  { to: "/$org/reports", label: "Reports", icon: FileChartColumn },
  { to: "/$org/status-pages", label: "Status pages", icon: Megaphone },
  { to: "/$org/maintenance", label: "Org-wide maintenance", icon: CalendarClock },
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

function NavGroup({
  label,
  items,
  org,
  project,
  badges,
}: {
  label?: string;
  items: Item[];
  org: string;
  project?: string;
  badges: Record<"project" | "org", number>;
}) {
  return (
    <SidebarGroup className="py-1">
      {label && <SidebarGroupLabel className="truncate">{label}</SidebarGroupLabel>}
      <SidebarGroupContent>
        <SidebarMenu>
          {items.map((item) => {
            const badge = item.badge ? badges[item.badge] : 0;
            return (
              <SidebarMenuItem key={item.to}>
                <SidebarMenuButton asChild tooltip={item.label} className="h-9">
                  <Link
                    to={item.to}
                    params={{ org, project }}
                    activeOptions={{ exact: item.exact }}
                    activeProps={{ "data-active": true }}
                  >
                    <item.icon />
                    <span>{item.label}</span>
                  </Link>
                </SidebarMenuButton>
                {badge ? (
                  <SidebarMenuBadge className="top-2 text-bad-foreground tabular-nums">
                    <span className="sr-only">Open incidents: </span>
                    {badge}
                  </SidebarMenuBadge>
                ) : null}
              </SidebarMenuItem>
            );
          })}
        </SidebarMenu>
      </SidebarGroupContent>
    </SidebarGroup>
  );
}

function MainMenu({ org, project }: { org: string; project?: Schemas["Project"] }) {
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const badges = {
    project: project?.counts.openIncidents ?? 0,
    org: projects.reduce((sum, p) => sum + p.counts.openIncidents, 0),
  };
  return (
    <>
      {project &&
        PROJECT_GROUPS.map((group, index) => (
          <NavGroup
            key={group.label ?? index}
            label={group.label ?? project.name}
            items={group.items}
            org={org}
            project={project.slug}
            badges={badges}
          />
        ))}
      <NavGroup label={organization.name} items={ORG_ITEMS} org={org} badges={badges} />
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

/**
 * Where switching to another project goes: the same section, so checks
 * stays checks, and a detail page's list, since the object is not in the
 * other project. Organization pages go to the project's overview.
 */
export function switchedPath(pathname: string, org: string, from: string | undefined, to: string) {
  const [, first, second, section] = pathname.split("/");
  const inProject = first === org && second !== undefined && second === from;
  return inProject && section ? `/${org}/${to}/${section}` : `/${org}/${to}`;
}

function ProjectSwitcher({ me, org, project }: { me: Schemas["Me"]; org: string; project?: Schemas["Project"] }) {
  const navigate = useNavigate();
  const pathname = useLocation({ select: (location) => location.pathname });
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const current = me.organizations.find((o) => o.slug === org);
  const orgName = current?.name ?? org;
  const name = project?.name ?? orgName;
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <SidebarMenuButton
          size="lg"
          className="h-11 data-[state=open]:bg-sidebar-accent"
          aria-label={`${name}, switch project`}
        >
          <span
            aria-hidden
            className="flex size-7 shrink-0 items-center justify-center rounded-md bg-primary type-label text-primary-foreground"
          >
            {initials(name).slice(0, 1)}
          </span>
          <span className="grid flex-1 text-left leading-tight">
            <span className="truncate font-medium">{name}</span>
            <span className="truncate type-meta text-muted-foreground">{project ? orgName : "No project"}</span>
          </span>
          <ChevronsUpDown className="ml-auto text-faint" />
        </SidebarMenuButton>
      </DropdownMenuTrigger>
      <DropdownMenuContent className="w-(--radix-dropdown-menu-trigger-width) min-w-60" align="start">
        <DropdownMenuLabel className="type-label text-faint">Projects in {orgName}</DropdownMenuLabel>
        {projects.length === 0 && (
          <DropdownMenuItem disabled className="text-muted-foreground">
            You reach no project here
          </DropdownMenuItem>
        )}
        {projects.map((p) => (
          <DropdownMenuItem
            key={p.id}
            onSelect={() => navigate({ to: switchedPath(pathname, org, project?.slug, p.slug) })}
          >
            <span
              aria-hidden
              className="flex size-5 items-center justify-center rounded-sm bg-muted type-label text-muted-foreground"
            >
              {initials(p.name).slice(0, 1)}
            </span>
            <span className="flex-1 truncate">{p.name}</span>
            {p.slug === project?.slug && <Check aria-label="Current" />}
          </DropdownMenuItem>
        ))}
        <DropdownMenuSeparator />
        <DropdownMenuSub>
          <DropdownMenuSubTrigger>
            <ArrowLeftRight />
            Switch organization
          </DropdownMenuSubTrigger>
          <DropdownMenuSubContent className="min-w-56">
            {me.organizations.map((o) => (
              <DropdownMenuItem key={o.id} onSelect={() => navigate({ to: "/$org", params: { org: o.slug } })}>
                <span className="flex-1 truncate">{o.name}</span>
                {o.slug === org && <Check aria-label="Current" />}
              </DropdownMenuItem>
            ))}
          </DropdownMenuSubContent>
        </DropdownMenuSub>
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
export function AppSidebar({
  me,
  org,
  project,
  back,
}: {
  me: Schemas["Me"];
  org: string;
  project?: Schemas["Project"];
  back: string;
}) {
  const pathname = useLocation({ select: (location) => location.pathname });
  const settings = inSettings(pathname, org);
  return (
    <Sidebar collapsible="icon" aria-label={settings ? "Settings" : "Main"}>
      <SidebarHeader className="h-14 justify-center border-b py-0">
        <SidebarMenu>
          <SidebarMenuItem>
            <ProjectSwitcher me={me} org={org} project={project} />
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarHeader>
      <SidebarContent>
        <SidebarGroup className="pb-0">
          <SidebarMenu>
            <SidebarMenuItem>
              <CommandMenu org={org} project={project?.slug} />
            </SidebarMenuItem>
          </SidebarMenu>
        </SidebarGroup>
        {settings ? <SettingsMenu org={org} back={back} /> : <MainMenu org={org} project={project} />}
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
