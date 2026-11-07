import { useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useMutation, useQuery, useQueryClient, useSuspenseQuery } from "@tanstack/react-query";
import { createContext, useContext, useEffect, useState } from "react";
import type { ReactNode } from "react";
import {
  BellRing,
  BookOpen,
  Bot,
  CalendarDays,
  CircleAlert,
  FolderPlus,
  ListChecks,
  MapPin,
  Megaphone,
  Search,
} from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import {
  channelsQuery,
  checksQuery,
  incidentsQuery,
  locationsQuery,
  orgQuery,
  projectsQuery,
  keys,
  schedulesQuery,
  setupQuery,
  statusPagesQuery,
} from "#/api/queries";
import { useConnectAgent } from "#/components/app/connect-agent";
import { searchDocs } from "#/components/app/docs/search";
import { ACTIVE, incidentRef } from "#/lib/incidents";
import { recentProjects, sectionIcon } from "#/components/app/nav";
import { settingsIcon, useSettingsGroups } from "#/components/app/settings-nav";
import { KindIcon, StatusDot, projectTone } from "#/components/app/status";
import {
  CommandDialog,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
} from "#/components/ui/command";
import { Button } from "#/components/ui/button";
import { Kbd } from "#/components/ui/kbd";
import { SidebarMenuButton } from "#/components/ui/sidebar";
import { useGateRights } from "#/hooks/use-rights";
import { FOOT, SIDEBAR, allowed, entryLabel, entryPath, settingsPath, tabPath, tabsAt } from "#/lib/navigation";

/** ⌘K on a Mac, Ctrl K elsewhere; known only once the page runs in the browser. */
function useShortcut() {
  const [mac, setMac] = useState(false);
  useEffect(() => setMac(/Mac|iPhone|iPad/.test(navigator.platform)), []);
  return mac ? "⌘K" : "Ctrl K";
}

type FindState = { open: boolean; setOpen: (open: boolean | ((open: boolean) => boolean)) => void };

const FindContext = createContext<FindState>({ open: false, setOpen: () => {} });

/**
 * Whether Find is open, held above the sidebar: on a phone the sidebar is a
 * sheet that unmounts as it closes, which would take an open Find with it.
 */
export function FindProvider({ children }: { children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return <FindContext value={{ open, setOpen }}>{children}</FindContext>;
}

/** The sidebar's way into Find, with its shortcut. */
export function FindButton() {
  const { setOpen } = useContext(FindContext);
  const shortcut = useShortcut();
  return (
    <SidebarMenuButton
      variant="outline"
      tooltip={`Find (${shortcut})`}
      className="h-9 text-muted-foreground"
      onClick={() => setOpen(true)}
    >
      <Search />
      <span className="flex-1">Find…</span>
      <Kbd className="group-data-[collapsible=icon]:hidden max-md:hidden">{shortcut}</Kbd>
    </SidebarMenuButton>
  );
}

/** The top bar's way into Find on a phone, where the sidebar is closed. */
export function FindIconButton() {
  const { setOpen } = useContext(FindContext);
  return (
    <Button variant="ghost" size="icon-sm" className="md:hidden" aria-label="Find" onClick={() => setOpen(true)}>
      <Search />
    </Button>
  );
}

/**
 * Find (⌘K or Ctrl K): the checks of the level the page is at, the
 * projects (an archived one only when searched for), Connect an agent,
 * the locations, status pages, alert channels and on-call schedules, every
 * section and each of its tabs, and the settings the caller may read, from
 * the same declaration as the sidebar and the settings menus. The objects
 * load only once Find opens.
 */
export function CommandMenu({ org, project }: { org: string; project?: Schemas["Project"] }) {
  const { open, setOpen } = useContext(FindContext);
  const [query, setQuery] = useState("");
  const navigate = useNavigate();
  const connectAgent = useConnectAgent();
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const slug = project?.slug;
  const rights = useGateRights(org, slug);
  const orgSettings = useSettingsGroups("organization", org);
  const projectSettings = useSettingsGroups("project", org, slug);
  const checks = useQuery({ ...checksQuery(org, slug ?? null), enabled: open });
  const locations = useQuery({ ...locationsQuery(org), enabled: open });
  const statusPages = useQuery({ ...statusPagesQuery(org), enabled: open });
  const incidents = useInfiniteQuery({ ...incidentsQuery(org, slug ?? null, ACTIVE), enabled: open });
  const active = incidents.data?.pages[0]?.items ?? [];
  const channels = useQuery({ ...channelsQuery(org), enabled: open && organization.can.includes("alerts.read") });
  const schedules = useQuery({ ...schedulesQuery(org), enabled: open && organization.can.includes("alerts.read") });
  const setup = useQuery({ ...setupQuery(org, slug ?? ""), enabled: open && Boolean(slug) });
  const queryClient = useQueryClient();
  const reopenGuide = useMutation({
    mutationFn: async () => {
      if (setup.data?.dismissedAt)
        await unwrap(
          api.DELETE("/api/v1/orgs/{org}/projects/{project}/setup/dismissal", {
            params: { path: { org, project: slug! } },
          }),
        );
    },
    onSettled: async () => {
      await queryClient.invalidateQueries({ queryKey: [...keys.org(org), "setup"] });
      await navigate({ to: "/$org/$project", params: { org, project: slug! } });
    },
  });
  // Find answers "how do I" too: the docs' own index, loaded the first time it is asked.
  const [docs, setDocs] = useState<Awaited<ReturnType<typeof searchDocs>>>([]);
  useEffect(() => {
    const text = query.trim();
    if (!open || text.length < 2) {
      setDocs([]);
      return;
    }
    let current = true;
    void searchDocs(text, 5).then((found) => {
      if (current) setDocs(found);
    });
    return () => {
      current = false;
    };
  }, [open, query]);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "k" && (event.metaKey || event.ctrlKey)) {
        event.preventDefault();
        setOpen((value) => !value);
      }
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [setOpen]);
  const go = (to: string, search?: Record<string, unknown>) => {
    setOpen(false);
    void navigate({ to, search });
  };
  const recent = new Set(recentProjects(projects).map((p) => p.id));
  const reachable = query.trim() ? projects : projects.filter((p) => !p.archivedAt);
  const ordered = [...reachable.filter((p) => recent.has(p.id)), ...reachable.filter((p) => !recent.has(p.id))];
  const pages = [...SIDEBAR, ...FOOT].filter((entry) => entry.key !== "settings" && allowed(entry.gate, rights));
  const inProject = Boolean(project);
  const scope = project?.name ?? organization.name;
  const names = new Map(projects.map((p) => [p.slug, p.name]));
  return (
    <>
      <CommandDialog
        open={open}
        onOpenChange={(next) => {
          setOpen(next);
          if (!next) setQuery("");
        }}
      >
        <CommandInput placeholder="Find a check, project, location or page…" value={query} onValueChange={setQuery} />
        <CommandList>
          <CommandEmpty>Nothing matches.</CommandEmpty>
          {checks.data && checks.data.length > 0 && (
            <CommandGroup heading={project ? `Checks in ${project.name}` : "Checks"}>
              {checks.data.map((check) => (
                <CommandItem
                  key={check.id}
                  value={`${check.name} ${check.projectSlug} ${check.tags.join(" ")}`}
                  onSelect={() => go(`/${org}/${check.projectSlug}/checks/${check.id}`)}
                >
                  <KindIcon kind={check.kind} />
                  <span className="flex-1 truncate">{check.name}</span>
                  {!project && <span className="type-meta text-faint">{names.get(check.projectSlug)}</span>}
                </CommandItem>
              ))}
            </CommandGroup>
          )}
          <CommandGroup heading="Projects">
            {ordered.map((p) => (
              <CommandItem key={p.id} value={`Go to ${p.name} ${p.slug}`} onSelect={() => go(`/${org}/${p.slug}`)}>
                <StatusDot tone={projectTone(p.status)} className="mx-1" />
                <span className="flex-1">Go to {p.name}</span>
                {p.archivedAt && <span className="type-meta text-faint">Archived</span>}
              </CommandItem>
            ))}
            {organization.can.includes("projects.create") && (
              <CommandItem value="New project" onSelect={() => go(`/${org}`, { create: true })}>
                <FolderPlus />
                New project…
              </CommandItem>
            )}
          </CommandGroup>
          {project && setup.data && setup.data.steps.some((item) => !item.done) && (
            <CommandGroup heading="Get started">
              <CommandItem
                value={`Set up ${project.name} setup guide get started`}
                onSelect={() => {
                  setOpen(false);
                  reopenGuide.mutate(undefined);
                }}
              >
                <ListChecks />
                Set up {project.name}
              </CommandItem>
            </CommandGroup>
          )}
          <CommandGroup heading="Agents">
            <CommandItem
              value="Connect an agent MCP Claude Code Cursor VS Code CLI"
              onSelect={() => {
                setOpen(false);
                connectAgent();
              }}
            >
              <Bot />
              Connect an agent…
            </CommandItem>
          </CommandGroup>
          <CommandGroup heading={scope}>
            {pages.flatMap((entry) => {
              const label = entryLabel(entry, inProject);
              const Icon = sectionIcon(entry.key, inProject);
              const tabs = tabsAt(entry, inProject).filter((tab) => tab.path && allowed(tab.gate, rights));
              return [
                <CommandItem
                  key={entry.key}
                  value={`${scope} ${label}`}
                  onSelect={() => go(entryPath(entry, org, project?.slug))}
                >
                  <Icon />
                  {label}
                </CommandItem>,
                ...tabs.map((tab) => (
                  <CommandItem
                    key={`${entry.key}/${tab.key}`}
                    value={`${scope} ${label} ${tab.label}`}
                    onSelect={() => go(tabPath(entry, tab, org, project?.slug))}
                  >
                    <Icon />
                    <span>
                      {label} <span className="text-faint">/</span> {tab.label}
                    </span>
                  </CommandItem>
                )),
              ];
            })}
          </CommandGroup>
          {locations.data && locations.data.length > 0 && (
            <CommandGroup heading="Locations">
              {locations.data.map((location) => (
                <CommandItem
                  key={location.id}
                  value={`Location ${location.name} ${location.slug}`}
                  onSelect={() => go(`/${org}/locations/${location.id}`)}
                >
                  <MapPin />
                  {location.name}
                </CommandItem>
              ))}
            </CommandGroup>
          )}
          {active.length > 0 && (
            <CommandGroup heading={project ? `Open incidents in ${project.name}` : "Open incidents"}>
              {active.map((incident) => (
                <CommandItem
                  key={incident.id}
                  value={`${incidentRef(incident)} ${incident.title} ${incident.projectSlug}`}
                  onSelect={() => go(`/${org}/${incident.projectSlug}/incidents/${incident.id}`)}
                >
                  <CircleAlert />
                  <span className="text-muted-foreground tabular-nums">{incidentRef(incident)}</span>
                  <span className="flex-1 truncate">{incident.title}</span>
                  {!project && <span className="type-meta text-faint">{names.get(incident.projectSlug)}</span>}
                </CommandItem>
              ))}
            </CommandGroup>
          )}
          {statusPages.data && statusPages.data.length > 0 && (
            <CommandGroup heading="Status pages">
              {statusPages.data.map((statusPage) => (
                <CommandItem
                  key={statusPage.id}
                  value={`Status page ${statusPage.title} ${statusPage.slug}`}
                  onSelect={() => go(`/${org}/status-pages/${statusPage.id}`)}
                >
                  <Megaphone />
                  {statusPage.title}
                </CommandItem>
              ))}
            </CommandGroup>
          )}
          {channels.data && channels.data.length > 0 && (
            <CommandGroup heading="Channels">
              {channels.data.map((channel) => (
                <CommandItem
                  key={channel.id}
                  value={`Channel ${channel.name}`}
                  onSelect={() => go(`/${org}/alerts/channels/${channel.id}`)}
                >
                  <BellRing />
                  {channel.name}
                </CommandItem>
              ))}
            </CommandGroup>
          )}
          {schedules.data && schedules.data.length > 0 && (
            <CommandGroup heading="On-call schedules">
              {schedules.data.map((schedule) => (
                <CommandItem
                  key={schedule.id}
                  value={`Schedule ${schedule.name}`}
                  onSelect={() => go(`/${org}/alerts/on-call/${schedule.id}`)}
                >
                  <CalendarDays />
                  {schedule.name}
                </CommandItem>
              ))}
            </CommandGroup>
          )}
          {project && projectSettings.length > 0 && (
            <CommandGroup heading="Project settings">
              {projectSettings
                .flatMap((group) => group.items)
                .map((item) => {
                  const Icon = settingsIcon("project", item.key);
                  return (
                    <CommandItem
                      key={item.key}
                      value={`Project settings ${item.label}`}
                      onSelect={() => go(settingsPath(item, org, project.slug))}
                    >
                      <Icon />
                      {item.label}
                    </CommandItem>
                  );
                })}
            </CommandGroup>
          )}
          <CommandGroup heading="Organization settings">
            {orgSettings
              .flatMap((group) => group.items)
              .map((item) => {
                const Icon = settingsIcon("organization", item.key);
                return (
                  <CommandItem
                    key={item.key}
                    value={`Organization settings ${item.label}`}
                    onSelect={() => go(settingsPath(item, org))}
                  >
                    <Icon />
                    {item.label}
                  </CommandItem>
                );
              })}
          </CommandGroup>
          {docs.length > 0 && (
            <CommandGroup heading="Documentation" forceMount>
              {docs.map((hit) => (
                <CommandItem
                  key={hit.path}
                  value={`docs ${hit.path}`}
                  forceMount
                  onSelect={() => {
                    setOpen(false);
                    const [to, hash] = hit.path.split("#");
                    void navigate({ to: to as "/docs", hash });
                  }}
                >
                  <BookOpen />
                  <span className="min-w-0 flex-1 truncate">
                    {hit.heading ? `${hit.title} / ${hit.heading}` : hit.title}
                  </span>
                  {/* The docs' group, as the docs' own search shows it, keeps a page
                      apart from the section of the app it is named after. */}
                  <span className="shrink-0 type-meta text-faint">{hit.group}</span>
                </CommandItem>
              ))}
            </CommandGroup>
          )}
        </CommandList>
      </CommandDialog>
    </>
  );
}
