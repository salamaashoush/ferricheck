import { useNavigate } from "@tanstack/react-router";
import { FileText, Hash, Search } from "lucide-react";
import { createContext, useContext, useEffect, useState } from "react";
import type { ReactNode } from "react";
import type MiniSearch from "minisearch";
import { Command, CommandEmpty, CommandGroup, CommandInput, CommandItem, CommandList } from "#/components/ui/command";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Kbd } from "#/components/ui/kbd";
import { SidebarMenuButton } from "#/components/ui/sidebar";
import { SEARCH_OPTIONS } from "#/docs/shared";
import type { SearchDocument } from "#/docs/shared";

type Hit = Pick<SearchDocument, "path" | "title" | "heading" | "group">;

type SearchState = { open: boolean; setOpen: (open: boolean) => void };

const SearchContext = createContext<SearchState>({ open: false, setOpen: () => {} });

let loading: Promise<MiniSearch<SearchDocument>> | undefined;

/** The index, built with the docs and fetched the first time search opens. */
export function loadSearch(): Promise<MiniSearch<SearchDocument>> {
  loading ??= Promise.all([import("minisearch"), import("virtual:docs/search")]).then(
    ([{ default: MiniSearchClass }, { default: index }]) =>
      MiniSearchClass.loadJSON<SearchDocument>(index, SEARCH_OPTIONS),
  );
  return loading;
}

/** Up to `limit` hits for `query`, best first. */
export async function searchDocs(query: string, limit = 12): Promise<Hit[]> {
  const index = await loadSearch();
  return index
    .search(query)
    .slice(0, limit)
    .map((hit) => ({ path: hit.path, title: hit.title, heading: hit.heading, group: hit.group }) as Hit);
}

function inTextField(target: EventTarget | null) {
  return (
    target instanceof HTMLElement &&
    (target.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName))
  );
}

/** Whether search is open, and ⌘K, Ctrl K and `/` to open it. */
export function DocsSearchProvider({ children }: { children: ReactNode }) {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "k" && (event.metaKey || event.ctrlKey)) {
        event.preventDefault();
        setOpen((value) => !value);
      } else if (event.key === "/" && !inTextField(event.target) && !event.metaKey && !event.ctrlKey) {
        event.preventDefault();
        setOpen(true);
      }
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, []);
  return (
    <SearchContext value={{ open, setOpen }}>
      {children}
      <DocsSearch />
    </SearchContext>
  );
}

function useShortcut() {
  const [mac, setMac] = useState(false);
  useEffect(() => setMac(/Mac|iPhone|iPad/.test(navigator.platform)), []);
  return mac ? "⌘K" : "Ctrl K";
}

/** The sidebar's way into search, as Find is the app's. */
export function SearchButton() {
  const { setOpen } = useContext(SearchContext);
  const shortcut = useShortcut();
  return (
    <SidebarMenuButton variant="outline" className="h-9 text-muted-foreground" onClick={() => setOpen(true)}>
      <Search />
      <span className="flex-1">Search docs…</span>
      <Kbd className="max-md:hidden">{shortcut}</Kbd>
    </SidebarMenuButton>
  );
}

/** The docs' search: pages and their sections, from the index the build wrote. */
function DocsSearch() {
  const { open, setOpen } = useContext(SearchContext);
  const navigate = useNavigate();
  const [query, setQuery] = useState("");
  const [hits, setHits] = useState<Hit[]>([]);
  useEffect(() => {
    if (!open) return;
    let current = true;
    const text = query.trim();
    if (!text) {
      void loadSearch();
      setHits([]);
      return;
    }
    void searchDocs(text).then((found) => {
      if (current) setHits(found);
    });
    return () => {
      current = false;
    };
  }, [open, query]);
  const go = (path: string) => {
    setOpen(false);
    setQuery("");
    const [to, hash] = path.split("#");
    void navigate({ to: to as "/docs", hash });
  };
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => {
        setOpen(next);
        if (!next) setQuery("");
      }}
    >
      <DialogContent className="top-[20vh] translate-y-0 overflow-hidden p-0 sm:max-w-[540px]" showCloseButton={false}>
        <DialogHeader className="sr-only">
          <DialogTitle>Search the docs</DialogTitle>
          <DialogDescription>Pages and their sections.</DialogDescription>
        </DialogHeader>
        <Command
          shouldFilter={false}
          className="[&_[cmdk-group-heading]]:type-label [&_[cmdk-group-heading]]:text-faint"
        >
          <CommandInput value={query} onValueChange={setQuery} placeholder="Search docs…" aria-label="Search docs" />
          <CommandList className="max-h-[min(60vh,420px)]">
            {query.trim() && <CommandEmpty>No pages match &ldquo;{query.trim()}&rdquo;.</CommandEmpty>}
            {hits.length > 0 && (
              <CommandGroup heading="Results">
                {hits.map((hit) => (
                  <CommandItem key={hit.path} value={hit.path} onSelect={() => go(hit.path)} className="gap-2.5">
                    {hit.heading ? <Hash className="text-faint" /> : <FileText className="text-faint" />}
                    <span className="min-w-0 flex-1 truncate">
                      {hit.heading ? (
                        <>
                          <span className="text-muted-foreground">{hit.title} / </span>
                          {hit.heading}
                        </>
                      ) : (
                        hit.title
                      )}
                    </span>
                    <span className="shrink-0 type-meta text-faint">{hit.group}</span>
                  </CommandItem>
                ))}
              </CommandGroup>
            )}
          </CommandList>
        </Command>
      </DialogContent>
    </Dialog>
  );
}
