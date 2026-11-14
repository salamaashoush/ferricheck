import { useLinkProps, useLocation, useMatches, useNavigate } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import {
  BellRing,
  Bot,
  Braces,
  Cable,
  DatabaseZap,
  CalendarClock,
  CalendarDays,
  Check,
  ChevronDown,
  ChevronsUpDown,
  CircleAlert,
  FolderKanban,
  FolderPlus,
  KeyRound,
  Layers,
  ListChecks,
  Lock,
  MapPin,
  Megaphone,
  MonitorPlay,
  Newspaper,
  Plus,
  Route as RouteIcon,
  Siren,
  Sparkles,
  Upload,
  UserPlus,
  Video,
} from "lucide-react";
import { Fragment, useEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import { onCreateShortcut } from "#/components/app/shortcuts";
import { cn } from "cn";
import type { Schemas } from "#/api/client";
import { orgQuery, projectsQuery, statusPagesQuery } from "#/api/queries";
import { useConnectAgent } from "#/components/app/connect-agent";
import { recentProjects } from "#/components/app/nav";
import { NewProjectDialog } from "#/components/app/new-project";
import { useProjectsWhere } from "#/components/app/scope";
import { StatusDot, projectTone, statusLabel } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import {
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
  CommandSeparator,
} from "#/components/ui/command";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Popover, PopoverContent, PopoverTrigger } from "#/components/ui/popover";
import { SidebarTrigger } from "#/components/ui/sidebar";
import { FindIconButton } from "#/components/app/command-menu";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { useRights } from "#/hooks/use-rights";
import type { ProjectAction } from "#/hooks/use-rights";
import { switchedPath } from "#/lib/navigation";
import { trailOf } from "#/lib/trail";
import type { Crumb } from "#/lib/trail";

/**
 * The project switcher, at the start of the top bar: "All projects" at
 * organization level, the project with its status inside one. Its search
 * is focused on open; selecting a project keeps the section the page is in
 * (`switchedPath`), and All projects goes to that section across projects.
 */
function ProjectSwitcher({ org, project }: { org: string; project?: Schemas["Project"] }) {
  const navigate = useNavigate();
  const pathname = useLocation({ select: (location) => location.pathname });
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [creating, setCreating] = useState(false);
  const search = useRef<HTMLInputElement>(null);
  // Reopened while it is still animating closed, the popover keeps its focus
  // scope and does not focus on open again; the search takes focus here.
  useEffect(() => {
    if (open) requestAnimationFrame(() => search.current?.focus());
  }, [open]);
  const name = project?.name ?? "All projects";
  const needle = query.trim().toLowerCase();
  const recent = recentProjects(projects);
  const shown = needle
    ? projects.filter((p) => p.name.toLowerCase().includes(needle) || p.slug.includes(needle))
    : projects.filter((p) => !p.archivedAt);
  const go = (to: string | null) => {
    setOpen(false);
    void navigate({ to: switchedPath(pathname, org, project?.slug, to) });
  };
  const row = (p: Schemas["Project"], group: string) => (
    <CommandItem key={`${group}:${p.id}`} value={`${group}:${p.slug}`} onSelect={() => go(p.slug)} className="gap-2.5">
      <StatusDot tone={projectTone(p.status)} />
      <span className="flex-1 truncate">
        {p.name}
        <span className="sr-only">, {statusLabel(p.status)}</span>
      </span>
      {p.archivedAt && <span className="type-meta text-faint">Archived</span>}
      {p.slug === project?.slug && <Check aria-label="Current" className="text-muted-foreground" />}
    </CommandItem>
  );
  return (
    <>
      <Popover
        open={open}
        onOpenChange={(next) => {
          setOpen(next);
          if (!next) setQuery("");
        }}
      >
        <PopoverTrigger asChild>
          <Button
            variant="ghost"
            size="sm"
            className="h-8 max-w-56 min-w-0 shrink gap-2 px-2 font-medium"
            aria-label={`${name}, switch project`}
          >
            {project ? (
              <StatusDot tone={projectTone(project.status)} />
            ) : (
              <FolderKanban aria-hidden className="text-muted-foreground" />
            )}
            <span className="truncate">{name}</span>
            <ChevronsUpDown aria-hidden className="text-faint" />
          </Button>
        </PopoverTrigger>
        <PopoverContent
          align="start"
          className="w-72 p-0"
          onOpenAutoFocus={(event) => {
            event.preventDefault();
            search.current?.focus();
          }}
        >
          <Command shouldFilter={false} label="Switch project">
            <CommandInput ref={search} placeholder="Find project…" value={query} onValueChange={setQuery} />
            <CommandList className="max-h-80">
              <CommandEmpty>No project matches.</CommandEmpty>
              {!needle && (
                <CommandGroup>
                  <CommandItem value="all-projects" onSelect={() => go(null)} className="gap-2.5">
                    <FolderKanban className="text-muted-foreground" />
                    <span className="flex-1">All projects</span>
                    {!project && <Check aria-label="Current" className="text-muted-foreground" />}
                  </CommandItem>
                </CommandGroup>
              )}
              {!needle && recent.length > 0 && (
                <CommandGroup heading="Recent">{recent.map((p) => row(p, "recent"))}</CommandGroup>
              )}
              {shown.length > 0 && (
                <CommandGroup heading={needle ? "Matching projects" : "Projects"}>
                  {shown.map((p) => row(p, "project"))}
                </CommandGroup>
              )}
            </CommandList>
            {organization.can.includes("projects.create") && (
              <>
                <CommandSeparator />
                <CommandGroup>
                  <CommandItem
                    value="create-project"
                    onSelect={() => {
                      setOpen(false);
                      setCreating(true);
                    }}
                    className="gap-2.5"
                  >
                    <Plus />
                    Create project
                  </CommandItem>
                </CommandGroup>
              </>
            )}
          </Command>
        </PopoverContent>
      </Popover>
      <NewProjectDialog org={org} orgName={organization.name} open={creating} onOpenChange={setCreating} />
    </>
  );
}

/** A segment of the trail that leads up: never marked current, since the last segment is. */
function CrumbLink({ to, label }: { to: string; label: string }) {
  const { "aria-current": _current, ...props } = useLinkProps({ to, activeOptions: { exact: true } });
  return (
    <a
      {...props}
      title={label}
      className="max-w-48 truncate rounded-sm text-muted-foreground transition-colors hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
    >
      {label}
    </a>
  );
}

/** The trail's separator: a slash, as a path reads, quieter than the names around it. */
function Slash({ always = false }: { always?: boolean }) {
  return (
    <li
      role="presentation"
      aria-hidden
      className={cn("shrink-0 text-border-strong select-none", always ? "block" : "hidden md:block")}
    >
      /
    </li>
  );
}

/**
 * Where the page sits, read from the start edge after `lead`: each segment
 * a link but the last, the page itself. Below `md` only the page shows
 * beside the lead.
 */
export function Trail({ crumbs, lead }: { crumbs: Crumb[]; lead?: ReactNode }) {
  return (
    <nav aria-label="Breadcrumb" className="min-w-0 flex-1">
      <ol className="flex min-w-0 items-center gap-1.5 md:gap-2">
        {lead && <li className="flex min-w-0 shrink items-center">{lead}</li>}
        {crumbs.map((crumb, i) => {
          const last = i === crumbs.length - 1;
          return (
            <Fragment key={crumb.id}>
              {(lead || i > 0) && <Slash always={last} />}
              <li className={cn("flex min-w-0 items-center", !last && "hidden md:flex")}>
                {last ? (
                  <span aria-current="page" title={crumb.label} className="truncate font-medium text-foreground">
                    {crumb.label}
                  </span>
                ) : (
                  <CrumbLink to={crumb.to} label={crumb.label} />
                )}
              </li>
            </Fragment>
          );
        })}
      </ol>
    </nav>
  );
}

/** The top bar's trail: the project switcher, then section, object and sub-page, as the sidebar labels them. */
function Breadcrumbs({ org, project }: { org: string; project?: Schemas["Project"] }) {
  const crumbs: Crumb[] = useMatches({ select: (matches) => trailOf(matches) });
  return <Trail crumbs={crumbs} lead={<ProjectSwitcher org={org} project={project} />} />;
}

/**
 * One menu for making anything, in the scope the page is in: inside a
 * project its items open there; at organization level an item that belongs
 * to a project asks which. It offers only what the caller may make, and
 * shows not at all when that is nothing.
 */
function CreateMenu({ org, project }: { org: string; project?: string }) {
  const navigate = useNavigate();
  const can = useRights(org);
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const [creating, setCreating] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  useEffect(() => onCreateShortcut(() => setMenuOpen(true)), []);
  const connectAgent = useConnectAgent();
  const checks = useProjectsWhere(org, "checks.edit");
  const responders = useProjectsWhere(org, "incidents.respond");
  const runners = useProjectsWhere(org, "sessions.run");
  const tunnels = useProjectsWhere(org, "tunnels.edit");
  const alerts = useProjectsWhere(org, "alerts.edit");
  const values = useProjectsWhere(org, "values.edit");
  const statusPages = useQuery({ ...statusPagesQuery(org), enabled: can.org("status_reports.post") }).data ?? [];

  /** An item that opens a page, or a list with its create dialog (`?create=true`). */
  const go = (key: string, label: string, icon: ReactNode, to: string, search?: Record<string, unknown>) => (
    <DropdownMenuItem key={key} onSelect={() => navigate({ to, search })}>
      {icon}
      {label}
    </DropdownMenuItem>
  );
  const here = project ? `/${org}/${project}` : `/${org}`;

  /** An item made in a project: there inside one, a submenu of projects at organization level. */
  const inProject = (
    label: string,
    icon: ReactNode,
    action: ProjectAction,
    where: Schemas["Project"][],
    open: (project: string) => void,
  ) => {
    if (project) {
      return can.project(project, action) ? (
        <DropdownMenuItem key={label} onSelect={() => open(project)}>
          {icon}
          {label}
        </DropdownMenuItem>
      ) : null;
    }
    if (where.length === 0) return null;
    if (where.length === 1) {
      return (
        <DropdownMenuItem key={label} onSelect={() => open(where[0]!.slug)}>
          {icon}
          {label}
        </DropdownMenuItem>
      );
    }
    return (
      <DropdownMenuSub key={label}>
        <DropdownMenuSubTrigger>
          {icon}
          {label}
        </DropdownMenuSubTrigger>
        <DropdownMenuSubContent className="min-w-52">
          <DropdownMenuLabel className="type-label text-faint">In which project?</DropdownMenuLabel>
          {where.map((p) => (
            <DropdownMenuItem key={p.id} onSelect={() => open(p.slug)} className="gap-2.5">
              <StatusDot tone={projectTone(p.status)} />
              <span className="truncate">{p.name}</span>
            </DropdownMenuItem>
          ))}
        </DropdownMenuSubContent>
      </DropdownMenuSub>
    );
  };

  const monitoring = [
    inProject("New check", <ListChecks />, "checks.edit", checks, (p) =>
      navigate({ to: "/$org/$project/checks/new", params: { org, project: p } }),
    ),
    inProject("New incident…", <CircleAlert />, "incidents.respond", responders, (p) =>
      navigate({ to: "/$org/$project/incidents", params: { org, project: p }, search: { create: true } }),
    ),
    project
      ? inProject("New maintenance window", <CalendarClock />, "alerts.edit", alerts, (p) =>
          navigate({ to: "/$org/$project/maintenance/new", params: { org, project: p } }),
        )
      : can.org("alerts.edit") && (
          <DropdownMenuItem
            key="maintenance"
            onSelect={() => navigate({ to: "/$org/maintenance/new", params: { org } })}
          >
            <CalendarClock />
            New maintenance window
          </DropdownMenuItem>
        ),
    // A route at organization level asks in its dialog whether it covers every project or one.
    (project ? can.project(project, "alerts.edit") : can.org("alerts.edit") || alerts.length > 0) &&
      go("route", "New alert route…", <RouteIcon />, `${here}/alerts`, { create: true }),
    can.org("channels.edit") &&
      go("channel", "New channel…", <BellRing />, `/${org}/alerts/channels`, { create: true }),
    can.org("alerts.edit") && go("policy", "New escalation policy", <Siren />, `/${org}/alerts/escalation/new`),
    can.org("alerts.edit") && go("schedule", "New on-call schedule", <CalendarDays />, `/${org}/alerts/on-call/new`),
  ].filter(Boolean);
  const testing = [
    inProject("New session…", <MonitorPlay />, "sessions.run", runners, (p) =>
      navigate({ to: "/$org/$project/sessions", params: { org, project: p }, search: { create: true } }),
    ),
    inProject("New agent session…", <Bot />, "sessions.run", runners, (p) =>
      navigate({
        to: "/$org/$project/sessions",
        params: { org, project: p },
        search: { create: true, preset: "mcp" },
      }),
    ),
    inProject("Record a journey…", <Video />, "checks.edit", checks, (p) =>
      navigate({
        to: "/$org/$project/sessions",
        params: { org, project: p },
        search: { create: true, preset: "recording" },
      }),
    ),
    inProject("Draft with AI…", <Sparkles />, "checks.edit", checks, (p) =>
      navigate({ to: "/$org/$project/drafts", params: { org, project: p }, search: { create: true } }),
    ),
    inProject("New tunnel…", <Cable />, "tunnels.edit", tunnels, (p) =>
      navigate({ to: "/$org/$project/tunnels", params: { org, project: p }, search: { create: true } }),
    ),
  ].filter(Boolean);
  const configuration = [
    (project ? can.project(project, "values.edit") : can.org("values.edit")) &&
      go("variable", "New variable…", <Braces />, `${here}/variables`, { create: true }),
    (project ? can.project(project, "values.edit") : can.org("values.edit")) &&
      go("secret", "New secret…", <Lock />, `${here}/variables`, { create: true, kind: "secret" }),
    inProject("New environment…", <Layers />, "values.edit", values, (p) =>
      navigate({ to: "/$org/$project/variables/environments", params: { org, project: p }, search: { create: true } }),
    ),
    inProject("Upload file…", <Upload />, "values.edit", values, (p) =>
      navigate({ to: "/$org/$project/variables/files", params: { org, project: p }, search: { create: true } }),
    ),
    can.org("values.edit") && (
      <DropdownMenuItem key="store" onSelect={() => navigate({ to: "/$org/variables/stores/new", params: { org } })}>
        <DatabaseZap />
        New secret store
      </DropdownMenuItem>
    ),
  ].filter(Boolean);
  const organizationItems = [
    can.org("projects.create") && (
      <DropdownMenuItem key="project" onSelect={() => setCreating(true)}>
        <FolderPlus />
        New project…
      </DropdownMenuItem>
    ),
    can.org("status_pages.edit") && (
      <DropdownMenuItem
        key="status-page"
        onSelect={() => navigate({ to: "/$org/status-pages", params: { org }, search: { create: true } })}
      >
        <Megaphone />
        New status page…
      </DropdownMenuItem>
    ),
    can.org("status_reports.post") &&
      statusPages.length > 0 &&
      (statusPages.length === 1 ? (
        <DropdownMenuItem
          key="status-report"
          onSelect={() =>
            navigate({
              to: "/$org/status-pages/$pageId",
              params: { org, pageId: statusPages[0]!.id },
              search: { create: true },
            })
          }
        >
          <Newspaper />
          New status report…
        </DropdownMenuItem>
      ) : (
        <DropdownMenuSub key="status-report">
          <DropdownMenuSubTrigger>
            <Newspaper />
            New status report…
          </DropdownMenuSubTrigger>
          <DropdownMenuSubContent className="min-w-52">
            <DropdownMenuLabel className="type-label text-faint">On which page?</DropdownMenuLabel>
            {statusPages.map((page) => (
              <DropdownMenuItem
                key={page.id}
                onSelect={() =>
                  navigate({
                    to: "/$org/status-pages/$pageId",
                    params: { org, pageId: page.id },
                    search: { create: true },
                  })
                }
              >
                <span className="truncate">{page.title}</span>
              </DropdownMenuItem>
            ))}
          </DropdownMenuSubContent>
        </DropdownMenuSub>
      )),
    can.org("locations.manage") && (
      <DropdownMenuItem
        key="location"
        onSelect={() => navigate({ to: "/$org/locations", params: { org }, search: { create: true } })}
      >
        <MapPin />
        New location…
      </DropdownMenuItem>
    ),
    can.org("members.manage") && (
      <DropdownMenuItem
        key="member"
        onSelect={() => navigate({ to: "/$org/settings/members", params: { org }, search: { create: true } })}
      >
        <UserPlus />
        Invite member…
      </DropdownMenuItem>
    ),
    can.org("keys.manage") && (
      <DropdownMenuItem
        key="key"
        onSelect={() => navigate({ to: "/$org/settings/api-keys", params: { org }, search: { create: true } })}
      >
        <KeyRound />
        New API key…
      </DropdownMenuItem>
    ),
  ].filter(Boolean);
  const groups = [
    { label: "Monitoring", items: monitoring },
    { label: "Testing", items: testing },
    { label: "Configuration", items: configuration },
    { label: "Organization", items: organizationItems },
  ].filter((group) => group.items.length > 0);
  if (groups.length === 0) return null;
  // Someone who may make something here may also connect an agent, which
  // acts as them; a viewer reaches the same dialog from Find and their account.
  const agent = (
    <DropdownMenuItem key="agent" onSelect={connectAgent}>
      <Bot />
      Connect an agent…
    </DropdownMenuItem>
  );
  const testingGroup = groups.find((group) => group.label === "Testing");
  if (testingGroup) testingGroup.items.push(agent);
  else groups.splice(Math.min(1, groups.length), 0, { label: "Testing", items: [agent] });
  return (
    <>
      <DropdownMenu open={menuOpen} onOpenChange={setMenuOpen}>
        <DropdownMenuTrigger asChild>
          <Button size="sm">
            <Plus />
            <span className="hidden sm:inline">Create</span>
            <ChevronDown className="-mr-0.5 hidden sm:block" />
            <span className="sr-only sm:hidden">Create</span>
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="min-w-60">
          {groups.map((group, index) => (
            <Fragment key={group.label}>
              {index > 0 && <DropdownMenuSeparator />}
              <DropdownMenuLabel className="type-label text-faint">{group.label}</DropdownMenuLabel>
              {group.items}
            </Fragment>
          ))}
        </DropdownMenuContent>
      </DropdownMenu>
      <NewProjectDialog org={org} orgName={organization.name} open={creating} onOpenChange={setCreating} />
    </>
  );
}

/**
 * The bar over every app page, 56px like the sidebar's header so their
 * bottom lines meet: the sidebar toggle, the project switcher and the
 * page's trail from the start, what is global (the live indicator,
 * Create) at the end.
 */
export function TopBar({ org, project, live }: { org: string; project?: Schemas["Project"]; live: boolean }) {
  return (
    <header
      role="banner"
      className="sticky top-0 z-(--z-header) flex h-14 shrink-0 items-center gap-2 border-b bg-background/90 px-3 backdrop-blur md:gap-3 md:px-4"
    >
      <SidebarTrigger className="-ml-1 shrink-0" />
      <Breadcrumbs org={org} project={project} />
      <div className="flex shrink-0 items-center gap-3">
        <Tooltip>
          <TooltipTrigger asChild>
            <span className="hidden items-center gap-1.5 type-meta text-muted-foreground lg:flex" tabIndex={0}>
              <span aria-hidden className={cn("size-1.5 rounded-full", live ? "bg-ok" : "bg-neutral")} />
              {live ? "Live" : "Connecting"}
            </span>
          </TooltipTrigger>
          <TooltipContent>
            {live ? "Results update as they arrive." : "Waiting for the event stream; data refreshes on navigation."}
          </TooltipContent>
        </Tooltip>
        <FindIconButton />
        <CreateMenu org={org} project={project?.slug} />
      </div>
    </header>
  );
}
