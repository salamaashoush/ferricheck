import { Link, useLocation, useNavigate } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import {
  ArrowLeftRight,
  BookOpen,
  Check,
  ChevronRight,
  ChevronsUpDown,
  LogOut,
  Monitor,
  Moon,
  Plus,
  Settings,
  Shield,
  Sun,
  User,
} from "lucide-react";
import { useState } from "react";
import { cn } from "cn";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { orgQuery, projectsQuery } from "#/api/queries";
import { CommandMenu } from "#/components/app/command-menu";
import { ORG_FROM_PROJECT, ORG_ITEMS, PROJECT_GROUPS, recentProjects } from "#/components/app/nav";
import type { Item } from "#/components/app/nav";
import { NewProjectDialog } from "#/components/app/new-project";
import { SettingsMenu, settingsOf } from "#/components/app/settings-nav";
import { StatusDot, projectTone, statusLabel } from "#/components/app/status";
import { THEMES, useThemePreference } from "#/components/app/theme";
import type { ThemeChoice } from "#/components/app/theme";
import { Avatar, AvatarFallback } from "#/components/ui/avatar";
import { Input } from "#/components/ui/input";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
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
  badges: Record<"project" | "others" | "org", number>;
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
                    <span className="sr-only">
                      {item.badge === "others" ? "Open incidents in other projects: " : "Open incidents: "}
                    </span>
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

/** The entry at the foot of the navigation that swaps it for a settings menu. */
function SettingsEntry({ label, to, org, project }: { label: string; to: string; org: string; project?: string }) {
  return (
    <SidebarGroup className="mt-auto py-1">
      <SidebarMenu>
        <SidebarMenuItem>
          <SidebarMenuButton asChild tooltip={label} className="h-9">
            <Link to={to} params={{ org, project }}>
              <Settings />
              <span className="flex-1">{label}</span>
              <ChevronRight aria-hidden className="text-faint" />
            </Link>
          </SidebarMenuButton>
        </SidebarMenuItem>
      </SidebarMenu>
    </SidebarGroup>
  );
}

/**
 * The navigation in its two states: a project's pages with the
 * organization's few beside them, or the organization's own pages.
 */
function MainMenu({ org, project }: { org: string; project?: Schemas["Project"] }) {
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const all = projects.reduce((sum, p) => sum + p.counts.openIncidents, 0);
  const own = project?.counts.openIncidents ?? 0;
  const badges = { project: own, others: all - own, org: all };
  if (!project) {
    return (
      <>
        <NavGroup label={organization.name} items={ORG_ITEMS} org={org} badges={badges} />
        <SettingsEntry label="Organization settings" to="/$org/settings" org={org} />
      </>
    );
  }
  return (
    <>
      {PROJECT_GROUPS.map((group, index) => (
        <NavGroup
          key={group.label ?? index}
          label={group.label ?? project.name}
          items={group.items}
          org={org}
          project={project.slug}
          badges={badges}
        />
      ))}
      <NavGroup label={organization.name} items={ORG_FROM_PROJECT} org={org} badges={badges} />
      <SettingsEntry label="Project settings" to="/$org/$project/settings" org={org} project={project.slug} />
    </>
  );
}

/**
 * Where switching to another project goes: the same section, so checks
 * stays checks, and a detail page's list, since the object is not in the
 * other project; a settings page stays the same settings page. Organization
 * pages go to the project's overview.
 */
export function switchedPath(pathname: string, org: string, from: string | undefined, to: string) {
  const [, first, second, section, page] = pathname.split("/");
  const inProject = first === org && second !== undefined && second === from;
  if (!inProject || !section) return `/${org}/${to}`;
  if (section === "settings" && page) return `/${org}/${to}/settings/${page}`;
  return `/${org}/${to}/${section}`;
}

/** Past this many projects the switcher offers a search. */
const SEARCH_FROM = 9;

function ProjectMark({ name, className }: { name: string; className?: string }) {
  return (
    <span
      aria-hidden
      className={cn(
        "flex size-5 shrink-0 items-center justify-center rounded-sm bg-muted type-label text-muted-foreground",
        className,
      )}
    >
      {initials(name).slice(0, 1)}
    </span>
  );
}

function ProjectRow({
  project,
  current,
  onSelect,
}: {
  project: Schemas["Project"];
  current: boolean;
  onSelect: () => void;
}) {
  return (
    <DropdownMenuItem onSelect={onSelect} className="gap-2.5">
      <StatusDot tone={projectTone(project.status)} />
      <ProjectMark name={project.name} />
      <span className="flex-1 truncate">
        {project.name}
        <span className="sr-only">, {statusLabel(project.status)}</span>
      </span>
      {current && <Check aria-label="Current" />}
    </DropdownMenuItem>
  );
}

/**
 * The sidebar's header, for both levels: the project and its organization
 * on a project's pages, the organization and "All projects" on its own.
 * Its menu finds a project (Recent, then all of them, each with its status),
 * makes one, and reaches the organization.
 */
function ProjectSwitcher({ me, org, project }: { me: Schemas["Me"]; org: string; project?: Schemas["Project"] }) {
  const navigate = useNavigate();
  const pathname = useLocation({ select: (location) => location.pathname });
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const [query, setQuery] = useState("");
  const [creating, setCreating] = useState(false);
  const orgName = organization.name;
  const name = project?.name ?? orgName;
  const recent = recentProjects(projects);
  const needle = query.trim().toLowerCase();
  const shown = needle
    ? projects.filter((p) => p.name.toLowerCase().includes(needle) || p.slug.includes(needle))
    : projects;
  const go = (slug: string) => navigate({ to: switchedPath(pathname, org, project?.slug, slug) });
  return (
    <>
      <DropdownMenu onOpenChange={(open) => !open && setQuery("")}>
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
              <span className="truncate type-meta text-muted-foreground">{project ? orgName : "All projects"}</span>
            </span>
            <ChevronsUpDown className="ml-auto text-faint" />
          </SidebarMenuButton>
        </DropdownMenuTrigger>
        <DropdownMenuContent className="w-(--radix-dropdown-menu-trigger-width) min-w-64" align="start">
          {projects.length >= SEARCH_FROM && (
            <div className="p-1 pb-2">
              <Input
                aria-label="Search projects"
                placeholder="Search projects"
                value={query}
                autoFocus
                className="h-8"
                onChange={(event) => setQuery(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === "ArrowDown") {
                    event.preventDefault();
                    event.currentTarget
                      .closest('[role="menu"]')
                      ?.querySelector<HTMLElement>('[role="menuitem"]')
                      ?.focus();
                  } else if (event.key !== "Escape") {
                    // Keeps the menu's type-ahead from taking the keys.
                    event.stopPropagation();
                  }
                }}
              />
            </div>
          )}
          {!needle && recent.length > 0 && (
            <DropdownMenuGroup aria-label="Recent">
              <DropdownMenuLabel className="type-label text-faint">Recent</DropdownMenuLabel>
              {recent.map((p) => (
                <ProjectRow key={p.id} project={p} current={p.slug === project?.slug} onSelect={() => go(p.slug)} />
              ))}
            </DropdownMenuGroup>
          )}
          <DropdownMenuGroup aria-label={`Projects in ${orgName}`}>
            <DropdownMenuLabel className="type-label text-faint">
              {needle ? "Matching projects" : `Projects in ${orgName}`}
            </DropdownMenuLabel>
            {shown.length === 0 && (
              <DropdownMenuItem disabled className="text-muted-foreground">
                {needle ? "No project matches." : "You reach no project here."}
              </DropdownMenuItem>
            )}
            {shown.map((p) => (
              <ProjectRow key={p.id} project={p} current={p.slug === project?.slug} onSelect={() => go(p.slug)} />
            ))}
          </DropdownMenuGroup>
          {organization.can.includes("projects.create") && (
            <DropdownMenuItem onSelect={() => setCreating(true)} className="gap-2.5">
              <Plus />
              New project…
            </DropdownMenuItem>
          )}
          <DropdownMenuSeparator />
          <DropdownMenuItem onSelect={() => navigate({ to: "/$org", params: { org } })} className="gap-2.5">
            <ProjectMark name={orgName} className="bg-primary text-primary-foreground" />
            {orgName}: all projects
          </DropdownMenuItem>
          <DropdownMenuItem onSelect={() => navigate({ to: "/$org/settings", params: { org } })}>
            <Settings />
            Organization settings
          </DropdownMenuItem>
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
          <DropdownMenuItem onSelect={() => navigate({ to: "/onboarding" })}>
            <Plus />
            New organization
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>
      <NewProjectDialog org={org} orgName={orgName} open={creating} onOpenChange={setCreating} />
    </>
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
 * The app's one navigation. Inside settings its content becomes that
 * settings menu with a way back, rather than a second menu beside this one.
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
  const settings = settingsOf(pathname, org);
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
              <CommandMenu org={org} project={project} />
            </SidebarMenuItem>
          </SidebarMenu>
        </SidebarGroup>
        {settings ? (
          <SettingsMenu kind={settings} org={org} project={project?.slug} back={back} />
        ) : (
          <MainMenu org={org} project={project} />
        )}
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
