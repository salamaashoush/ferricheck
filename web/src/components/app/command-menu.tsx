import { useNavigate } from "@tanstack/react-router";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { Search } from "lucide-react";
import { checksQuery } from "#/api/queries";
import { KindIcon } from "#/components/app/status";
import { Button } from "#/components/ui/button";
import {
  CommandDialog,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
} from "#/components/ui/command";
import { Kbd } from "#/components/ui/kbd";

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
  { label: "Alert channels", to: "/$org/settings/alerts" },
  { label: "Locations", to: "/$org/settings/locations" },
  { label: "Tunnels", to: "/$org/settings/tunnels" },
  { label: "Secrets", to: "/$org/settings/secrets" },
  { label: "API keys", to: "/$org/settings/api-keys" },
  { label: "Members", to: "/$org/settings/members" },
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
      <Button
        variant="outline"
        size="sm"
        className="w-56 justify-between text-muted-foreground"
        onClick={() => setOpen(true)}
      >
        <span className="flex items-center gap-2">
          <Search className="size-4" />
          Search
        </span>
        <Kbd>⌘K</Kbd>
      </Button>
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
        </CommandList>
      </CommandDialog>
    </>
  );
}
