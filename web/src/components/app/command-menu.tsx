import { useLocation, useNavigate, useParams } from "@tanstack/react-router";
import {
  useInfiniteQuery,
  useMutation,
  useQueries,
  useQuery,
  useQueryClient,
  useSuspenseQuery,
} from "@tanstack/react-query";
import { useTheme } from "next-themes";
import { toast } from "sonner";
import { createContext, useContext, useEffect, useState } from "react";
import type { ReactNode } from "react";
import {
  ArrowRight,
  BellRing,
  BookOpen,
  Bot,
  Building2,
  Cable,
  CalendarDays,
  Check as CheckMark,
  CheckCheck,
  CircleAlert,
  CircleCheck,
  FlaskConical,
  FolderKanban,
  FolderPlus,
  GitCommitHorizontal,
  Link2,
  ListChecks,
  MapPin,
  Megaphone,
  MonitorPlay,
  Moon,
  Pause,
  Play,
  Plus,
  Radar,
  Search,
  Shield,
  Sparkles,
  Sun,
  Target,
  Zap,
} from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import type { Check } from "#/api/queries";
import {
  agentRunsQuery,
  browserSessionsQuery,
  channelsQuery,
  checkChoicesQuery,
  checkQuery,
  incidentQuery,
  incidentsQuery,
  keys,
  locationsQuery,
  meQuery,
  orgQuery,
  projectsQuery,
  resolveQuery,
  schedulesQuery,
  setupQuery,
  slosQuery,
  statusPagesQuery,
  suitesQuery,
  tunnelsQuery,
} from "#/api/queries";
import { useCheckActions } from "#/components/app/check-actions";
import { useConnectAgent } from "#/components/app/connect-agent";
import { detectPastedUrl, useUrlProbe } from "#/components/app/url-probe";
import { useThemePreference } from "#/components/app/theme";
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
import { useAction } from "#/hooks/use-action";
import { useGateRights, useRights } from "#/hooks/use-rights";
import { kindLabel, sessionTitle } from "#/lib/browser-sessions";
import { formatSloPercent } from "#/lib/slo";
import {
  FOOT,
  SIDEBAR,
  allowed,
  entryLabel,
  entryPath,
  entryVisibleAt,
  settingsPath,
  switchedPath,
  tabPath,
  tabsAt,
} from "#/lib/navigation";

/** ⌘K on a Mac, Ctrl K elsewhere; known only once the page runs in the browser. */
function useShortcut() {
  const [mac, setMac] = useState(false);
  useEffect(() => setMac(/Mac|iPhone|iPad/.test(navigator.platform)), []);
  return mac ? "⌘K" : "Ctrl K";
}

type FindState = {
  open: boolean;
  setOpen: (open: boolean | ((open: boolean) => boolean)) => void;
};

const FindContext = createContext<FindState>({
  open: false,
  setOpen: () => {},
});

/**
 * Whether Find is open, held above the sidebar: on a phone the sidebar is a
 * sheet that unmounts as it closes, which would take an open Find with it.
 */
export function FindProvider({ children }: { children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return <FindContext value={{ open, setOpen }}>{children}</FindContext>;
}

/** Opens the command menu from anywhere inside FindProvider. */
export function useOpenFind() {
  const { setOpen } = useContext(FindContext);
  return () => setOpen(true);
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

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const PASTED: { kind: Schemas["ObjectKind"]; label: string }[] = [
  { kind: "run", label: "Run" },
  { kind: "session", label: "Session" },
  { kind: "incident", label: "Incident" },
];

/** Run now and Pause or Resume for the check the page shows. */
function CheckActions({ org, check, close }: { org: string; check: Check; close: () => void }) {
  const { runNow, toggle } = useCheckActions(org, check);
  return (
    <>
      <CommandItem
        value={`Run ${check.name} now`}
        onSelect={() => {
          close();
          runNow.mutate(undefined);
        }}
      >
        <Zap />
        Run {check.name} now
      </CommandItem>
      <CommandItem
        value={`${check.enabled ? "Pause" : "Resume"} ${check.name}`}
        onSelect={() => {
          close();
          toggle.mutate(undefined);
        }}
      >
        {check.enabled ? <Pause /> : <Play />}
        {check.enabled ? "Pause" : "Resume"} {check.name}
      </CommandItem>
    </>
  );
}

/** Acknowledge and resolve for the active incident the page shows. */
function IncidentActions({
  org,
  incident,
  close,
}: {
  org: string;
  incident: Pick<Schemas["Incident"], "id" | "number" | "status" | "title" | "projectSlug">;
  close: () => void;
}) {
  const can = useRights(org);
  const invalidates = [keys.incidents(org), keys.checks(org), [...keys.org(org), "overview"]];
  const acknowledge = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/acknowledge", {
          params: {
            path: { org, project: incident.projectSlug, id: incident.id },
          },
        }),
      ),
    { success: `${incidentRef(incident)} acknowledged`, invalidates },
  );
  const resolve = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/incidents/{id}/resolve", {
          params: {
            path: { org, project: incident.projectSlug, id: incident.id },
          },
          body: {},
        }),
      ),
    { success: `${incidentRef(incident)} resolved`, invalidates },
  );
  if (!can.project(incident.projectSlug, "incidents.respond") || incident.status === "resolved") return null;
  return (
    <>
      {incident.status === "open" && (
        <CommandItem
          value={`Acknowledge ${incidentRef(incident)} ${incident.title}`}
          onSelect={() => {
            close();
            acknowledge.mutate(undefined);
          }}
        >
          <CircleCheck />
          Acknowledge {incidentRef(incident)}
        </CommandItem>
      )}
      <CommandItem
        value={`Resolve ${incidentRef(incident)} ${incident.title}`}
        onSelect={() => {
          close();
          resolve.mutate(undefined);
        }}
      >
        <CheckCheck />
        Resolve {incidentRef(incident)}
      </CommandItem>
    </>
  );
}

/**
 * Find (⌘K or Ctrl K): actions on the page's check or incident and
 * app-wide ones, the object a pasted id names, suites and live sessions,
 * the checks of the level the page is at, the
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
  const pathname = useLocation({ select: (location) => location.pathname });
  const connectAgent = useConnectAgent();
  const openUrlProbe = useUrlProbe();
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const me = useQuery({ ...meQuery, enabled: open });
  const slug = project?.slug;
  const hasQuery = query.trim().length > 0;
  const rights = useGateRights(org, slug);
  const orgSettings = useSettingsGroups("organization", org);
  const projectSettings = useSettingsGroups("project", org, slug);
  // The server finds checks by what is typed, a page of them, however many
  // the project holds.
  const checks = useQuery({
    ...checkChoicesQuery(org, slug ?? null, [], query),
    enabled: open && hasQuery,
  });
  const locations = useQuery({
    ...locationsQuery(org),
    enabled: open && hasQuery,
  });
  const statusPages = useQuery({
    ...statusPagesQuery(org),
    enabled: open && hasQuery,
  });
  const incidents = useInfiniteQuery({
    ...incidentsQuery(org, slug ?? null, ACTIVE),
    enabled: open && hasQuery,
  });
  const active = incidents.data?.pages[0]?.items ?? [];
  const channels = useQuery({
    ...channelsQuery(org),
    enabled: open && hasQuery && organization.can.includes("alerts.read"),
  });
  const schedules = useQuery({
    ...schedulesQuery(org),
    enabled: open && hasQuery && organization.can.includes("alerts.read"),
  });
  const setup = useQuery({
    ...setupQuery(org, slug ?? ""),
    enabled: open && hasQuery && Boolean(slug),
  });
  const here = useParams({ strict: false }) as {
    checkId?: string;
    incidentId?: string;
  };
  const currentCheck = useQuery({
    ...checkQuery(org, slug ?? "", here.checkId ?? ""),
    enabled: open && Boolean(slug && here.checkId),
  });
  const currentIncident = useQuery({
    ...incidentQuery(org, slug ?? "", here.incidentId ?? ""),
    enabled: open && Boolean(slug && here.incidentId),
  });
  const suites = useQuery({
    ...suitesQuery(org, slug ?? null, {}),
    enabled: open && hasQuery,
  });
  const slos = useQuery({
    ...slosQuery(org, slug ?? ""),
    enabled: open && hasQuery && Boolean(slug),
  });
  const tunnels = useQuery({
    ...tunnelsQuery(org, slug ?? null),
    enabled: open && hasQuery,
  });
  const agentRuns = useInfiniteQuery({
    ...agentRunsQuery(org, slug ?? null),
    enabled: open && hasQuery,
  });
  const recentAgentRuns = agentRuns.data?.pages[0]?.items.slice(0, 10) ?? [];
  const sessions = useInfiniteQuery({
    ...browserSessionsQuery(org, slug ?? null, { status: "live" }),
    enabled: open && hasQuery,
  });
  const liveSessions = sessions.data?.pages[0]?.items ?? [];
  const pasted = query.trim();
  const resolved = useQueries({
    queries: PASTED.map(({ kind }) => ({
      ...resolveQuery(org, kind, pasted),
      enabled: open && UUID.test(pasted),
      retry: false,
    })),
  });
  const { resolvedTheme } = useTheme();
  const { setTheme } = useThemePreference();
  const can = useRights(org);
  const canEdit = slug ? can.project(slug, "checks.edit") : false;
  const canProbeInProject = slug ? can.project(slug, "checks.run") || canEdit : false;
  const canRun = slug ? can.project(slug, "sessions.run") : false;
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
      await queryClient.invalidateQueries({
        queryKey: [...keys.org(org), "setup"],
      });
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
  const close = () => {
    setOpen(false);
    setQuery("");
  };
  const go = (to: string, search?: Record<string, unknown>) => {
    close();
    void navigate({ to, search });
  };
  const recent = new Set(recentProjects(projects).map((p) => p.id));
  const reachable = hasQuery ? projects : projects.filter((p) => !p.archivedAt);
  const ordered = [...reachable.filter((p) => recent.has(p.id)), ...reachable.filter((p) => !recent.has(p.id))];
  const organizations = me.data?.organizations ?? [];
  const inProject = Boolean(project);
  const pages = [...SIDEBAR, ...FOOT].filter(
    (entry) => entry.key !== "settings" && entryVisibleAt(entry, inProject) && allowed(entry.gate, rights),
  );
  const scope = project?.name ?? organization.name;
  const names = new Map(projects.map((p) => [p.slug, p.name]));
  const pastedUrl = detectPastedUrl(query);
  const probeProjectSlug =
    slug ??
    ordered.find((p) => !p.archivedAt && (can.project(p.slug, "checks.run") || can.project(p.slug, "checks.edit")))
      ?.slug;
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
          {pastedUrl && probeProjectSlug && (
            <CommandGroup heading="Quick probe" forceMount>
              <CommandItem
                value={`Probe ${pastedUrl} now`}
                forceMount
                onSelect={() => {
                  close();
                  openUrlProbe({
                    org,
                    project: probeProjectSlug,
                    url: pastedUrl,
                    autoRun: true,
                  });
                }}
              >
                <Radar />
                <span className="min-w-0 flex-1 truncate">
                  Probe <span className="font-mono">{pastedUrl}</span> now
                </span>
                {!slug && <span className="shrink-0 type-meta text-faint">{names.get(probeProjectSlug)}</span>}
              </CommandItem>
            </CommandGroup>
          )}
          {UUID.test(pasted) && resolved.some((found) => found.data) && (
            <CommandGroup heading="Go to" forceMount>
              {resolved.map((found, index) =>
                found.data ? (
                  <CommandItem
                    key={PASTED[index]!.kind}
                    value={`${PASTED[index]!.label} ${pasted}`}
                    forceMount
                    onSelect={() => go(`/${org}/go/${PASTED[index]!.kind}/${pasted}`)}
                  >
                    <ArrowRight />
                    <span className="flex-1">Open {PASTED[index]!.label.toLowerCase()}</span>
                    <span className="truncate font-mono type-meta text-faint">{pasted}</span>
                  </CommandItem>
                ) : null,
              )}
            </CommandGroup>
          )}
          <CommandGroup heading="Actions">
            {currentCheck.data && <CheckActions org={org} check={currentCheck.data} close={close} />}
            {currentIncident.data && <IncidentActions org={org} incident={currentIncident.data} close={close} />}
            {slug && canProbeInProject && (
              <CommandItem
                value="Probe a URL check latency lighthouse ssl accessibility"
                onSelect={() => {
                  close();
                  openUrlProbe({ org, project: slug });
                }}
              >
                <Radar />
                Probe a URL…
              </CommandItem>
            )}
            {slug && canEdit && (
              <CommandItem value="New check" onSelect={() => go(`/${org}/${slug}/checks/new`)}>
                <Plus />
                New check
              </CommandItem>
            )}
            {slug && canEdit && (
              <CommandItem
                value="New SLO objective error budget"
                onSelect={() => go(`/${org}/${slug}/slos`, { create: true })}
              >
                <Target />
                New SLO…
              </CommandItem>
            )}
            {slug && canEdit && (
              <CommandItem
                value="Record change event deploy release"
                onSelect={() => go(`/${org}/${slug}/change-events`, { create: true })}
              >
                <GitCommitHorizontal />
                Record change event
              </CommandItem>
            )}
            {slug && canEdit && (
              <CommandItem
                value="Start agent run write check with AI"
                onSelect={() => go(`/${org}/${slug}/agent-runs`, { create: true })}
              >
                <Sparkles />
                Start agent run…
              </CommandItem>
            )}
            {slug && canRun && (
              <CommandItem
                value="New session browser"
                onSelect={() => go(`/${org}/${slug}/sessions`, { create: true })}
              >
                <MonitorPlay />
                New session…
              </CommandItem>
            )}
            {me.data?.user.isStaff && (
              <CommandItem value="Instance Admin staff organizations plans" onSelect={() => go(`/${org}/admin`)}>
                <Shield />
                Instance Admin
              </CommandItem>
            )}
            <CommandItem
              value="Switch theme dark light"
              onSelect={() => {
                close();
                setTheme(resolvedTheme === "dark" ? "light" : "dark");
              }}
            >
              {resolvedTheme === "dark" ? <Sun /> : <Moon />}
              Switch to {resolvedTheme === "dark" ? "light" : "dark"} theme
            </CommandItem>
            <CommandItem
              value="Copy link to this page"
              onSelect={() => {
                close();
                void navigator.clipboard.writeText(window.location.href).then(() => toast.success("Link copied"));
              }}
            >
              <Link2 />
              Copy link to this page
            </CommandItem>
          </CommandGroup>
          {hasQuery && slug && slos.data && slos.data.length > 0 && (
            <CommandGroup heading="SLOs">
              {slos.data.map((slo) => (
                <CommandItem
                  key={slo.id}
                  value={`SLO ${slo.name} ${slo.description} ${slo.sliKind} ${slo.id}`}
                  onSelect={() => go(`/${org}/${slug}/slos`)}
                >
                  <Target />
                  <span className="flex-1 truncate">{slo.name}</span>
                  <span className="type-meta text-faint tabular-nums">{formatSloPercent(slo.targetPct)}</span>
                </CommandItem>
              ))}
            </CommandGroup>
          )}
          {hasQuery && tunnels.data && tunnels.data.length > 0 && (
            <CommandGroup heading="Tunnels">
              {tunnels.data.map((tunnel) => (
                <CommandItem
                  key={tunnel.id}
                  value={`Tunnel ${tunnel.name} ${tunnel.description} ${tunnel.projectSlug} ${tunnel.id}`}
                  onSelect={() => go(`/${org}/${tunnel.projectSlug}/tunnels/${tunnel.id}`)}
                >
                  <Cable />
                  <span className="flex-1 truncate">{tunnel.name}</span>
                  {!project && <span className="type-meta text-faint">{names.get(tunnel.projectSlug)}</span>}
                </CommandItem>
              ))}
            </CommandGroup>
          )}
          {hasQuery && recentAgentRuns.length > 0 && (
            <CommandGroup heading="Agent runs">
              {recentAgentRuns.map((run) => {
                const label = run.goal || run.summary || run.url || `Agent run ${run.id.slice(0, 8)}`;
                return (
                  <CommandItem
                    key={run.id}
                    value={`Agent run ${label} ${run.kind} ${run.status} ${run.projectSlug} ${run.id}`}
                    onSelect={() => go(`/${org}/${run.projectSlug}/agent-runs/${run.id}`)}
                  >
                    <Sparkles />
                    <span className="flex-1 truncate">{label}</span>
                    <span className="type-meta text-faint">{run.status}</span>
                  </CommandItem>
                );
              })}
            </CommandGroup>
          )}
          {hasQuery && suites.data && suites.data.length > 0 && (
            <CommandGroup heading="Suites">
              {suites.data.map((suite) => (
                <CommandItem
                  key={suite.id}
                  value={`Suite ${suite.name} ${suite.projectSlug}`}
                  onSelect={() => go(`/${org}/${suite.projectSlug}/suites/${suite.id}`)}
                >
                  <FlaskConical />
                  <span className="flex-1 truncate">{suite.name}</span>
                  {!project && <span className="type-meta text-faint">{names.get(suite.projectSlug)}</span>}
                </CommandItem>
              ))}
            </CommandGroup>
          )}
          {hasQuery && liveSessions.length > 0 && (
            <CommandGroup heading="Live sessions">
              {liveSessions.map((session) => (
                <CommandItem
                  key={session.id}
                  value={`Session ${sessionTitle(session)} ${session.id}`}
                  onSelect={() => go(`/${org}/${session.projectSlug}/sessions/${session.id}`)}
                >
                  <MonitorPlay />
                  <span className="flex-1 truncate">{sessionTitle(session)}</span>
                  <span className="type-meta text-faint">{kindLabel(session)}</span>
                </CommandItem>
              ))}
            </CommandGroup>
          )}
          {hasQuery && checks.data && checks.data.items.length > 0 && (
            <CommandGroup heading={project ? `Checks in ${project.name}` : "Checks"}>
              {checks.data.items.map((check) => (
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
          <CommandGroup heading="Switch project">
            {project && (
              <CommandItem
                value="All projects organization"
                onSelect={() => go(switchedPath(pathname, org, project.slug, null))}
              >
                <FolderKanban />
                <span className="flex-1">All projects</span>
              </CommandItem>
            )}
            {(hasQuery ? ordered : ordered.slice(0, 6)).map((p) => (
              <CommandItem
                key={p.id}
                value={`Go to ${p.name} ${p.slug}`}
                onSelect={() => go(switchedPath(pathname, org, project?.slug, p.slug))}
              >
                <StatusDot tone={projectTone(p.status)} className="mx-1" />
                <span className="flex-1">Go to {p.name}</span>
                {p.archivedAt && <span className="type-meta text-faint">Archived</span>}
                {p.slug === project?.slug && <CheckMark aria-label="Current" className="text-muted-foreground" />}
              </CommandItem>
            ))}
            {organization.can.includes("projects.create") && (
              <CommandItem value="New project" onSelect={() => go(`/${org}`, { create: true })}>
                <FolderPlus />
                New project…
              </CommandItem>
            )}
          </CommandGroup>
          {organizations.length > 1 && (
            <CommandGroup heading="Switch organization">
              {organizations.map((o) => (
                <CommandItem
                  key={o.id}
                  value={`Switch organization ${o.name} ${o.slug}`}
                  onSelect={() => go(`/${o.slug}`)}
                >
                  <Building2 />
                  <span className="flex-1 truncate">{o.name}</span>
                  {o.slug === org && <CheckMark aria-label="Current" className="text-muted-foreground" />}
                </CommandItem>
              ))}
            </CommandGroup>
          )}
          {hasQuery && project && setup.data && setup.data.steps.some((item) => !item.done) && (
            <CommandGroup heading="Get started">
              <CommandItem
                value={`Set up ${project.name} setup guide get started`}
                onSelect={() => {
                  close();
                  reopenGuide.mutate(undefined);
                }}
              >
                <ListChecks />
                Set up {project.name}
              </CommandItem>
            </CommandGroup>
          )}
          {hasQuery && (
            <CommandGroup heading="Agents">
              <CommandItem
                value="Connect an agent MCP Claude Code Cursor VS Code CLI"
                onSelect={() => {
                  close();
                  connectAgent();
                }}
              >
                <Bot />
                Connect an agent…
              </CommandItem>
            </CommandGroup>
          )}
          <CommandGroup heading={hasQuery ? scope : "Quick navigation"}>
            {pages.flatMap((entry) => {
              const label = entryLabel(entry, inProject);
              const Icon = sectionIcon(entry.key, inProject);
              const tabs = hasQuery
                ? tabsAt(entry, inProject).filter((tab) => tab.path && allowed(tab.gate, rights))
                : [];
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
          {hasQuery && locations.data && locations.data.length > 0 && (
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
          {hasQuery && active.length > 0 && (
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
          {hasQuery && statusPages.data && statusPages.data.length > 0 && (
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
          {hasQuery && channels.data && channels.data.length > 0 && (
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
          {hasQuery && schedules.data && schedules.data.length > 0 && (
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
          {hasQuery && project && projectSettings.length > 0 && (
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
          {hasQuery && (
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
          )}
          {docs.length > 0 && (
            <CommandGroup heading="Documentation" forceMount>
              {docs.map((hit) => (
                <CommandItem
                  key={hit.path}
                  value={`docs ${hit.path}`}
                  forceMount
                  onSelect={() => {
                    close();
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
