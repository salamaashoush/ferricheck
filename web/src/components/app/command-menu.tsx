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

const PAGES = [
  { label: "Overview", to: "/$org" },
  { label: "Checks", to: "/$org/checks" },
  { label: "New check", to: "/$org/checks/new" },
  { label: "Incidents", to: "/$org/incidents" },
  { label: "Runs", to: "/$org/runs" },
  { label: "Reports", to: "/$org/reports" },
  { label: "AI drafts", to: "/$org/drafts" },
  { label: "Status pages", to: "/$org/status-pages" },
  { label: "Maintenance", to: "/$org/maintenance" },
  { label: "Suites", to: "/$org/suites" },
  { label: "Sessions", to: "/$org/sessions" },
] as const;

export function CommandMenu({ org }: { org: string }) {
  const [open, setOpen] = useState(false);
  const navigate = useNavigate();
  const checks = useQuery({ ...checksQuery(org), enabled: open });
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
                  onSelect={() => go("/$org/checks/$checkId", { org, checkId: check.id })}
                >
                  <KindIcon kind={check.kind} />
                  {check.name}
                </CommandItem>
              ))}
            </CommandGroup>
          )}
          <CommandGroup heading="Pages">
            {PAGES.map((page) => (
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
