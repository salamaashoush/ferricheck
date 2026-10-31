import { useNavigate } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { FolderPlus, Search } from "lucide-react";
import type { Schemas } from "#/api/client";
import { checksQuery, orgQuery, projectsQuery } from "#/api/queries";
import { ORG_PAGES, PROJECT_PAGES, recentProjects } from "#/components/app/nav";
import { ORG_SETTINGS, PROJECT_SETTINGS } from "#/components/app/settings-nav";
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

/**
 * Find (⌘K): the projects, the current project's checks, pages and
 * settings, the organization's pages and settings, and New project.
 */
export function CommandMenu({ org, project }: { org: string; project?: Schemas["Project"] }) {
  const [open, setOpen] = useState(false);
  const navigate = useNavigate();
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const slug = project?.slug;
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
  const go = (to: string, params: Record<string, string>, search?: Record<string, unknown>) => {
    setOpen(false);
    void navigate({ to, params, search });
  };
  const recent = new Set(recentProjects(projects).map((p) => p.id));
  const ordered = [...projects.filter((p) => recent.has(p.id)), ...projects.filter((p) => !recent.has(p.id))];
  return (
    <>
      <SidebarMenuButton
        variant="outline"
        tooltip="Find (⌘K)"
        className="h-9 text-muted-foreground"
        onClick={() => setOpen(true)}
      >
        <Search />
        <span className="flex-1">Find…</span>
        <Kbd className="group-data-[collapsible=icon]:hidden">⌘K</Kbd>
      </SidebarMenuButton>
      <CommandDialog open={open} onOpenChange={setOpen}>
        <CommandInput placeholder="Jump to a project, check or page…" />
        <CommandList>
          <CommandEmpty>Nothing matches.</CommandEmpty>
          {project && checks.data && checks.data.length > 0 && (
            <CommandGroup heading={`Checks in ${project.name}`}>
              {checks.data.map((check) => (
                <CommandItem
                  key={check.id}
                  value={`${check.name} ${check.tags.join(" ")}`}
                  onSelect={() =>
                    go("/$org/$project/checks/$checkId", { org, project: project.slug, checkId: check.id })
                  }
                >
                  <KindIcon kind={check.kind} />
                  {check.name}
                </CommandItem>
              ))}
            </CommandGroup>
          )}
          <CommandGroup heading="Projects">
            {ordered.map((p) => (
              <CommandItem
                key={p.id}
                value={`Go to ${p.name} ${p.slug}`}
                onSelect={() => go("/$org/$project", { org, project: p.slug })}
              >
                <StatusDot tone={projectTone(p.status)} className="mx-1" />
                Go to {p.name}
              </CommandItem>
            ))}
            {organization.can.includes("projects.create") && (
              <CommandItem value="New project" onSelect={() => go("/$org/projects", { org }, { create: true })}>
                <FolderPlus />
                New project…
              </CommandItem>
            )}
          </CommandGroup>
          {project && (
            <CommandGroup heading={project.name}>
              {PROJECT_PAGES.map((page) => (
                <CommandItem
                  key={page.to}
                  value={`${project.name} ${page.label}`}
                  onSelect={() => go(page.to, { org, project: project.slug })}
                >
                  <page.icon />
                  {page.label}
                </CommandItem>
              ))}
              <CommandItem
                value={`${project.name} New check`}
                onSelect={() => go("/$org/$project/checks/new", { org, project: project.slug })}
              >
                New check
              </CommandItem>
            </CommandGroup>
          )}
          {project && (
            <CommandGroup heading="Project settings">
              {PROJECT_SETTINGS.flatMap((group) => group.items).map((item) => (
                <CommandItem
                  key={item.to}
                  value={`Project settings ${item.label}`}
                  onSelect={() => go(item.to, { org, project: project.slug })}
                >
                  <item.icon />
                  {item.label}
                </CommandItem>
              ))}
            </CommandGroup>
          )}
          <CommandGroup heading={organization.name}>
            {ORG_PAGES.map((page) => (
              <CommandItem
                key={page.to}
                value={`${organization.name} ${page.label}`}
                onSelect={() => go(page.to, { org })}
              >
                <page.icon />
                {page.label}
              </CommandItem>
            ))}
          </CommandGroup>
          <CommandGroup heading="Organization settings">
            {ORG_SETTINGS.flatMap((group) => group.items).map((item) => (
              <CommandItem
                key={item.to}
                value={`Organization settings ${item.label}`}
                onSelect={() => go(item.to, { org })}
              >
                <item.icon />
                {item.label}
              </CommandItem>
            ))}
          </CommandGroup>
        </CommandList>
      </CommandDialog>
    </>
  );
}
