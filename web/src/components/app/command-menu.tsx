import { useNavigate } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { FolderPlus, Search } from "lucide-react";
import type { Schemas } from "#/api/client";
import { checksQuery, orgQuery, projectsQuery } from "#/api/queries";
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
import { Kbd } from "#/components/ui/kbd";
import { SidebarMenuButton } from "#/components/ui/sidebar";
import { useGateRights } from "#/hooks/use-rights";
import { SIDEBAR, allowed, entryLabel, entryPath, settingsPath } from "#/lib/navigation";

/** ⌘K on a Mac, Ctrl K elsewhere; known only once the page runs in the browser. */
function useShortcut() {
  const [mac, setMac] = useState(false);
  useEffect(() => setMac(/Mac|iPhone|iPad/.test(navigator.platform)), []);
  return mac ? "⌘K" : "Ctrl K";
}

/**
 * Find (⌘K or Ctrl K): the current project's checks, the projects (an
 * archived one only when searched for), the pages of the level the page is
 * at, and the settings the caller may read, from the same declaration as
 * the sidebar and the settings menus.
 */
export function CommandMenu({ org, project }: { org: string; project?: Schemas["Project"] }) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const navigate = useNavigate();
  const shortcut = useShortcut();
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const slug = project?.slug;
  const rights = useGateRights(org, slug);
  const orgSettings = useSettingsGroups("organization", org);
  const projectSettings = useSettingsGroups("project", org, slug);
  const checks = useQuery({ ...checksQuery(org, slug ?? ""), enabled: open && Boolean(slug) });
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "k" && (event.metaKey || event.ctrlKey)) {
        event.preventDefault();
        setOpen((value) => !value);
      }
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, []);
  const go = (to: string, search?: Record<string, unknown>) => {
    setOpen(false);
    void navigate({ to, search });
  };
  const recent = new Set(recentProjects(projects).map((p) => p.id));
  const reachable = query.trim() ? projects : projects.filter((p) => !p.archivedAt);
  const ordered = [...reachable.filter((p) => recent.has(p.id)), ...reachable.filter((p) => !recent.has(p.id))];
  const pages = SIDEBAR.filter((entry) => allowed(entry.gate, rights));
  const scope = project?.name ?? organization.name;
  return (
    <>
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
      <CommandDialog
        open={open}
        onOpenChange={(next) => {
          setOpen(next);
          if (!next) setQuery("");
        }}
      >
        <CommandInput placeholder="Jump to a project, check or page…" value={query} onValueChange={setQuery} />
        <CommandList>
          <CommandEmpty>Nothing matches.</CommandEmpty>
          {project && checks.data && checks.data.length > 0 && (
            <CommandGroup heading={`Checks in ${project.name}`}>
              {checks.data.map((check) => (
                <CommandItem
                  key={check.id}
                  value={`${check.name} ${check.tags.join(" ")}`}
                  onSelect={() => go(`/${org}/${project.slug}/checks/${check.id}`)}
                >
                  <KindIcon kind={check.kind} />
                  {check.name}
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
          <CommandGroup heading={scope}>
            {pages.map((entry) => {
              const label = entryLabel(entry, Boolean(project));
              const Icon = sectionIcon(entry.key, Boolean(project));
              return (
                <CommandItem
                  key={entry.key}
                  value={`${scope} ${label}`}
                  onSelect={() => go(entryPath(entry, org, project?.slug))}
                >
                  <Icon />
                  {label}
                </CommandItem>
              );
            })}
          </CommandGroup>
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
        </CommandList>
      </CommandDialog>
    </>
  );
}
