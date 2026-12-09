import { createElement } from "react";
import { Link, useMatches, useNavigate } from "@tanstack/react-router";
import { useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import {
  BookOpen,
  Check,
  ChevronsUpDown,
  LogOut,
  Monitor,
  Moon,
  Plus,
  Shield,
  ShieldAlert,
  Sun,
  User,
} from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { orgQuery, projectsQuery } from "#/api/queries";
import { FindButton } from "#/components/app/command-menu";
import { initials, sectionIcon } from "#/components/app/nav";
import { THEMES, useThemePreference } from "#/components/app/theme";
import type { ThemeChoice } from "#/components/app/theme";
import { Avatar, AvatarFallback } from "#/components/ui/avatar";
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
import { useGateRights } from "#/hooks/use-rights";
import { FOOT, SIDEBAR, SIDEBAR_GROUP_LABELS, allowed, entryLabel, entryPath, entryVisibleAt } from "#/lib/navigation";
import type { Entry } from "#/lib/navigation";
import { sectionOf } from "#/lib/trail";

const THEME_ICON = { system: Monitor, light: Sun, dark: Moon } as const;

/** The sidebar entry the page belongs to, by the section its deepest loaded route declares. */
export function useSection() {
  return useMatches({ select: (matches) => sectionOf(matches) });
}

function OrgMark({ name, size = "md" }: { name: string; size?: "sm" | "md" }) {
  return (
    <span
      aria-hidden
      className={
        size === "md"
          ? "flex size-7 shrink-0 items-center justify-center rounded-md bg-primary type-label text-primary-foreground"
          : "flex size-5 shrink-0 items-center justify-center rounded-sm bg-muted type-label text-muted-foreground"
      }
    >
      {initials(name).slice(0, 1)}
    </span>
  );
}

/** The sidebar's header: the organization, and every other one the person belongs to. */
function OrgSwitcher({ me, org }: { me: Schemas["Me"]; org: string }) {
  const navigate = useNavigate();
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <SidebarMenuButton
          size="lg"
          className="h-10 data-[state=open]:bg-sidebar-accent"
          aria-label={`${organization.name}, switch organization`}
        >
          <OrgMark name={organization.name} />
          <span className="flex-1 truncate font-medium">{organization.name}</span>
          <ChevronsUpDown className="ml-auto text-faint" />
        </SidebarMenuButton>
      </DropdownMenuTrigger>
      <DropdownMenuContent className="w-(--radix-dropdown-menu-trigger-width) min-w-60" align="start">
        <DropdownMenuGroup aria-label="Organizations">
          <DropdownMenuLabel className="type-label text-faint">Organizations</DropdownMenuLabel>
          {me.organizations.map((o) => (
            <DropdownMenuItem
              key={o.id}
              className="gap-2.5"
              onSelect={() => navigate({ to: "/$org", params: { org: o.slug } })}
            >
              <OrgMark name={o.name} size="sm" />
              <span className="flex-1 truncate">{o.name}</span>
              {o.slug === org && <Check aria-label="Current" />}
            </DropdownMenuItem>
          ))}
          {me.refusedOrganizations.map((o) => (
            <DropdownMenuItem
              key={o.slug}
              className="gap-2.5"
              onSelect={() => navigate({ to: "/$org", params: { org: o.slug } })}
            >
              <OrgMark name={o.name} size="sm" />
              <span className="flex-1 truncate">{o.name}</span>
              <ShieldAlert aria-label="Outside its allowed networks" className="text-faint" />
            </DropdownMenuItem>
          ))}
        </DropdownMenuGroup>
        <DropdownMenuSeparator />
        <DropdownMenuItem className="gap-2.5" onSelect={() => navigate({ to: "/onboarding" })}>
          <Plus />
          New organization
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function NavEntry({
  entry,
  org,
  project,
  active,
  badge = 0,
}: {
  entry: Entry;
  org: string;
  project?: string;
  active: boolean;
  badge?: number;
}) {
  const label = entryLabel(entry, Boolean(project));
  const icon = createElement(sectionIcon(entry.key, Boolean(project)));
  return (
    <SidebarMenuItem>
      <SidebarMenuButton asChild tooltip={label} isActive={active} className="h-[25px] text-[13px]">
        <Link
          to={entryPath(entry, org, project)}
          activeOptions={{ exact: true }}
          aria-current={active ? "page" : undefined}
        >
          {icon}
          <span>{label}</span>
        </Link>
      </SidebarMenuButton>
      {badge > 0 && (
        <SidebarMenuBadge className="text-bad-foreground tabular-nums">
          <span className="sr-only">Open incidents: </span>
          {badge}
        </SidebarMenuBadge>
      )}
    </SidebarMenuItem>
  );
}

/**
 * The one list of sections, the same at both levels: every entry keeps its
 * place and label, and only the first reads Projects at organization level
 * and Overview inside a project. Each shows the organization's projects at
 * organization level, or the project's inside one.
 */
function Sections({ org, project }: { org: string; project?: Schemas["Project"] }) {
  const section = useSection();
  const rights = useGateRights(org, project?.slug);
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const incidents = project
    ? project.counts.openIncidents
    : projects.reduce((sum, p) => sum + p.counts.openIncidents, 0);
  const entries = SIDEBAR.filter((entry) => entryVisibleAt(entry, Boolean(project)) && allowed(entry.gate, rights));
  const groups: { id: number; label?: string; entries: Entry[] }[] = [];
  for (const entry of entries) {
    const last = groups.at(-1);
    if (last && last.id === entry.group) {
      last.entries.push(entry);
    } else {
      groups.push({ id: entry.group, label: SIDEBAR_GROUP_LABELS[entry.group], entries: [entry] });
    }
  }
  return (
    <>
      {groups.map((group) => (
        <SidebarGroup key={group.id} className="px-2 py-0.5">
          {group.label && (
            <SidebarGroupLabel className="h-4 text-[10px] uppercase tracking-wider text-faint group-data-[collapsible=icon]:pointer-events-none group-data-[collapsible=icon]:-mt-4">
              {group.label}
            </SidebarGroupLabel>
          )}
          <SidebarGroupContent>
            <SidebarMenu className="gap-0">
              {group.entries.map((entry) => (
                <NavEntry
                  key={entry.key}
                  entry={entry}
                  org={org}
                  project={project?.slug}
                  active={section === entry.key}
                  badge={entry.key === "incidents" ? incidents : 0}
                />
              ))}
            </SidebarMenu>
          </SidebarGroupContent>
        </SidebarGroup>
      ))}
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
        <SidebarMenuButton size="lg" className="h-10" aria-label={`${me.user.name}, account menu`}>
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
        <DropdownMenuItem onSelect={() => navigate({ to: "/account" })}>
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
 * The app's one navigation, the same at organization level and inside a
 * project: the organization, Find, the sections, Usage and Settings, and
 * the person.
 * Which project the sections show is chosen in the top bar.
 */
export function AppSidebar({ me, org, project }: { me: Schemas["Me"]; org: string; project?: Schemas["Project"] }) {
  const section = useSection();
  const rights = useGateRights(org, project?.slug);
  return (
    <Sidebar collapsible="icon" aria-label="Main">
      <SidebarHeader className="h-14 justify-center border-b py-0">
        <SidebarMenu>
          <SidebarMenuItem>
            <OrgSwitcher me={me} org={org} />
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarHeader>
      <SidebarContent className="gap-0">
        <SidebarGroup className="px-2 py-1">
          <SidebarMenu>
            <SidebarMenuItem>
              <FindButton />
            </SidebarMenuItem>
          </SidebarMenu>
        </SidebarGroup>
        <Sections org={org} project={project} />
        <SidebarGroup className="mt-auto px-2 py-0.5">
          <SidebarMenu className="gap-0">
            {FOOT.filter((entry) => allowed(entry.gate, rights)).map((entry) => (
              <NavEntry
                key={entry.key}
                entry={entry}
                org={org}
                project={project?.slug}
                active={section === entry.key}
              />
            ))}
            <SidebarMenuItem>
              <SidebarMenuButton asChild tooltip="Docs" className="h-[25px] text-[13px]">
                <Link to="/docs">
                  <BookOpen />
                  <span>Docs</span>
                </Link>
              </SidebarMenuButton>
            </SidebarMenuItem>
          </SidebarMenu>
        </SidebarGroup>
      </SidebarContent>
      <SidebarFooter className="border-t py-1.5">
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
