import { useNavigate } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { Search } from "lucide-react";
import { checksQuery } from "#/api/queries";
import { KindIcon } from "#/components/app/status";
import { SETTINGS_GROUPS } from "#/components/app/settings-nav";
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

const PROJECT_PAGES = [
  { label: "Overview", to: "/$org/$project" },
  { label: "Checks", to: "/$org/$project/checks" },
  { label: "New check", to: "/$org/$project/checks/new" },
  { label: "Incidents", to: "/$org/$project/incidents" },
  { label: "Runs", to: "/$org/$project/runs" },
  { label: "Maintenance", to: "/$org/$project/maintenance" },
  { label: "AI drafts", to: "/$org/$project/drafts" },
  { label: "Suites", to: "/$org/$project/suites" },
  { label: "Sessions", to: "/$org/$project/sessions" },
] as const;

const ORG_PAGES = [
  { label: "All incidents", to: "/$org/incidents" },
  { label: "Reports", to: "/$org/reports" },
  { label: "Status pages", to: "/$org/status-pages" },
  { label: "Org-wide maintenance", to: "/$org/maintenance" },
] as const;

export function CommandMenu({ org, project }: { org: string; project?: string }) {
  const [open, setOpen] = useState(false);
  const navigate = useNavigate();
  const checks = useQuery({ ...checksQuery(org, project ?? ""), enabled: open && Boolean(project) });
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
  const go = (to: string, params: Record<string, string>) => {
    setOpen(false);
    void navigate({ to, params });
  };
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
        <CommandInput placeholder="Jump to a check or page…" />
        <CommandList>
          <CommandEmpty>Nothing matches.</CommandEmpty>
          {checks.data && checks.data.length > 0 && (
            <CommandGroup heading="Checks">
              {checks.data.map((check) => (
                <CommandItem
                  key={check.id}
                  value={`${check.name} ${check.tags.join(" ")}`}
                  onSelect={() =>
                    go("/$org/$project/checks/$checkId", { org, project: project ?? "", checkId: check.id })
                  }
                >
                  <KindIcon kind={check.kind} />
                  {check.name}
                </CommandItem>
              ))}
            </CommandGroup>
          )}
          {project && (
            <CommandGroup heading="Project">
              {PROJECT_PAGES.map((page) => (
                <CommandItem key={page.to} onSelect={() => go(page.to, { org, project })}>
                  {page.label}
                </CommandItem>
              ))}
            </CommandGroup>
          )}
          <CommandGroup heading="Organization">
            {ORG_PAGES.map((page) => (
              <CommandItem key={page.to} onSelect={() => go(page.to, { org })}>
                {page.label}
              </CommandItem>
            ))}
          </CommandGroup>
          <CommandGroup heading="Settings">
            {SETTINGS_GROUPS.flatMap((group) => group.items).map((item) => (
              <CommandItem key={item.to} value={`Settings ${item.label}`} onSelect={() => go(item.to, { org })}>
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
