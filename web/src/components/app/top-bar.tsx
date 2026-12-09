import { useLocation, useMatches, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import {
  Bot,
  CalendarClock,
  Check,
  ChevronDown,
  ChevronsUpDown,
  CircleAlert,
  FolderKanban,
  FolderPlus,
  ListChecks,
  MonitorPlay,
  Plus,
  Search,
  Sparkles,
  Video,
} from "lucide-react";
import { Fragment, useEffect, useRef, useState } from "react";
import type { ReactNode } from "react";
import { onCreateShortcut } from "#/components/app/shortcuts";
import { cn } from "cn";
import type { Schemas } from "#/api/client";
import { orgQuery, projectsQuery } from "#/api/queries";
import { TopBarAgentButton, useConnectAgent } from "#/components/app/connect-agent";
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
import { FindIconButton, useOpenFind } from "#/components/app/command-menu";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { useRights } from "#/hooks/use-rights";
import type { ProjectRight } from "#/hooks/use-rights";
import { Trail } from "#/components/app/trail";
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
      {p.counts.openIncidents > 0 && (
        <span
          className="rounded-full bg-bad-subtle px-1.5 py-0.5 type-meta font-medium text-bad-foreground tabular-nums"
          aria-label={`${p.counts.openIncidents} open ${p.counts.openIncidents === 1 ? "incident" : "incidents"}`}
        >
          {p.counts.openIncidents}
        </span>
      )}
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

/** The top bar's trail: the project switcher, then section, object and sub-page, as the sidebar labels them. */
function Breadcrumbs({ org, project }: { org: string; project?: Schemas["Project"] }) {
  const crumbs: Crumb[] = useMatches({ select: (matches) => trailOf(matches) });
  return <Trail crumbs={crumbs} lead={<ProjectSwitcher org={org} project={project} />} />;
}

/**
 * Streamlined menu for the top high-frequency create actions in the current
 * scope, with a subtle pointer to ⌘K for everything else.
 */
function CreateMenu({ org, project }: { org: string; project?: string }) {
  const navigate = useNavigate();
  const can = useRights(org);
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const [creating, setCreating] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  useEffect(() => onCreateShortcut(() => setMenuOpen(true)), []);
  const connectAgent = useConnectAgent();
  const openFind = useOpenFind();
  const checks = useProjectsWhere(org, "checks.edit");
  const responders = useProjectsWhere(org, "incidents.respond");
  const runners = useProjectsWhere(org, "sessions.run");
  const alerts = useProjectsWhere(org, "alerts.edit");

  /** An item made in a project: there inside one, a submenu of projects at organization level. */
  const inProject = (
    label: string,
    icon: ReactNode,
    action: ProjectRight,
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

  const monitorAndTest = [
    inProject("New check", <ListChecks />, "checks.edit", checks, (p) =>
      navigate({ to: "/$org/$project/checks/new", params: { org, project: p } }),
    ),
    inProject("Record a journey", <Video />, "checks.edit", checks, (p) =>
      navigate({
        to: "/$org/$project/sessions",
        params: { org, project: p },
        search: { create: true, preset: "recording" },
      }),
    ),
    inProject("Write check with AI", <Sparkles />, "checks.edit", checks, (p) =>
      navigate({ to: "/$org/$project/agent-runs", params: { org, project: p }, search: { create: true } }),
    ),
    inProject("New browser session", <MonitorPlay />, "sessions.run", runners, (p) =>
      navigate({ to: "/$org/$project/sessions", params: { org, project: p }, search: { create: true } }),
    ),
  ].filter(Boolean);

  const respond = [
    inProject("New incident", <CircleAlert />, "incidents.respond", responders, (p) =>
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
  ].filter(Boolean);

  const workspace = [
    can.org("projects.create") && (
      <DropdownMenuItem key="project" onSelect={() => setCreating(true)}>
        <FolderPlus />
        New project
      </DropdownMenuItem>
    ),
  ].filter(Boolean);

  const groups = [
    { label: "Monitor & test", items: monitorAndTest },
    { label: "Respond", items: respond },
    { label: "Workspace", items: workspace },
  ].filter((group) => group.items.length > 0);
  if (groups.length === 0) return null;

  // Someone who may make something here may also connect an agent, which
  // acts as them; a viewer reaches the same dialog from Find and their account.
  const agent = (
    <DropdownMenuItem key="agent" onSelect={connectAgent}>
      <Bot />
      Connect an agent
    </DropdownMenuItem>
  );
  const workspaceGroup = groups.find((group) => group.label === "Workspace");
  if (workspaceGroup) workspaceGroup.items.push(agent);
  else groups.push({ label: "Workspace", items: [agent] });

  return (
    <>
      <DropdownMenu open={menuOpen} onOpenChange={setMenuOpen}>
        <DropdownMenuTrigger asChild>
          <Button variant="outline" size="sm" className="gap-1 px-2" aria-label="Create" title="Create new…">
            <Plus className="size-3.5" />
            <ChevronDown className="size-3 text-muted-foreground" />
            <span className="sr-only">Create</span>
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
          <DropdownMenuSeparator />
          <DropdownMenuItem onSelect={openFind} className="type-meta text-muted-foreground">
            <Search className="size-3.5" />
            More actions in ⌘K…
          </DropdownMenuItem>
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
        <TopBarAgentButton />
        <FindIconButton />
        <CreateMenu org={org} project={project?.slug} />
      </div>
    </header>
  );
}
