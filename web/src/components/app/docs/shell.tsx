import { Link, useLocation, useMatches } from "@tanstack/react-router";
import { Monitor, Moon, Sun } from "lucide-react";
import { useEffect } from "react";
import type { CSSProperties, ReactNode } from "react";
import { useTheme } from "next-themes";
import { Logo } from "#/components/app/brand";
import { DocsSearchProvider, SearchButton } from "#/components/app/docs/search";
import { DocsValuesProvider } from "#/components/app/docs/values";
import { THEMES } from "#/components/app/theme";
import type { ThemeChoice } from "#/components/app/theme";
import { Trail } from "#/components/app/top-bar";
import type { Crumb } from "#/lib/trail";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import {
  Sidebar,
  SidebarContent,
  SidebarGroup,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarHeader,
  SidebarInset,
  SidebarMenu,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarProvider,
  SidebarTrigger,
  useSidebar,
} from "#/components/ui/sidebar";
import { DOCS } from "#/docs/nav";
import type { DocsGroup } from "#/docs/nav";

const THEME_ICON = { system: Monitor, light: Sun, dark: Moon } as const;

/** The docs' trail for `pathname`: Docs, the group, the page, as the sidebar names them. */
export function docsTrail(pathname: string): Crumb[] {
  const crumbs: Crumb[] = [{ id: "docs", label: "Docs", to: "/docs" }];
  for (const group of DOCS as readonly DocsGroup[]) {
    for (const page of group.pages) {
      const path = page.href ?? `/docs/${group.slug}/${page.slug}`;
      if (pathname === path || pathname.startsWith(`${path}/`)) {
        const first = group.pages[0]!;
        crumbs.push({ id: group.slug, label: group.title, to: first.href ?? `/docs/${group.slug}/${first.slug}` });
        crumbs.push({ id: path, label: page.title, to: path });
        return crumbs;
      }
    }
  }
  return crumbs;
}

/** A reader's theme, kept in this browser: the docs have no account to keep it on. */
function ThemeMenu() {
  const { theme, setTheme } = useTheme();
  const choice = (theme ?? "system") as ThemeChoice;
  const Icon = THEME_ICON[choice];
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button variant="ghost" size="icon-sm" aria-label="Theme" title="Theme">
          <Icon />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end">
        <DropdownMenuRadioGroup value={choice} onValueChange={setTheme}>
          {THEMES.map((option) => {
            const OptionIcon = THEME_ICON[option.value];
            return (
              <DropdownMenuRadioItem key={option.value} value={option.value}>
                <OptionIcon /> {option.label}
              </DropdownMenuRadioItem>
            );
          })}
        </DropdownMenuRadioGroup>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

function CloseSheetOnNavigate() {
  const pathname = useLocation({ select: (location) => location.pathname });
  const { setOpenMobile } = useSidebar();
  useEffect(() => setOpenMobile(false), [pathname, setOpenMobile]);
  return null;
}

/** Every group and its pages, the current one marked. */
function DocsSidebar() {
  const pathname = useLocation({ select: (location) => location.pathname });
  return (
    <Sidebar collapsible="offcanvas" aria-label="Documentation">
      <SidebarHeader className="h-14 justify-center border-b py-0">
        <Link
          to="/docs"
          activeOptions={{ exact: true }}
          className="flex items-center gap-2 rounded-md px-2 font-semibold tracking-tight focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
        >
          <Logo />
          ferricheck
          <span className="font-normal text-muted-foreground">Docs</span>
        </Link>
      </SidebarHeader>
      <SidebarContent className="gap-0">
        <SidebarGroup className="pb-1">
          <SidebarMenu>
            <SidebarMenuItem>
              <SearchButton />
            </SidebarMenuItem>
          </SidebarMenu>
        </SidebarGroup>
        {(DOCS as readonly DocsGroup[]).map((group) => (
          <SidebarGroup key={group.slug} className="py-1">
            <SidebarGroupLabel className="type-label text-faint">{group.title}</SidebarGroupLabel>
            <SidebarGroupContent>
              <SidebarMenu className="gap-0">
                {group.pages.map((page) => {
                  const path = page.href ?? `/docs/${group.slug}/${page.slug}`;
                  const current = pathname === path || pathname.startsWith(`${path}/`);
                  return (
                    <SidebarMenuItem key={path}>
                      <SidebarMenuButton asChild isActive={current}>
                        <Link to={path as "/docs"} aria-current={current ? "page" : undefined}>
                          <span>{page.title}</span>
                        </Link>
                      </SidebarMenuButton>
                    </SidebarMenuItem>
                  );
                })}
              </SidebarMenu>
            </SidebarGroupContent>
          </SidebarGroup>
        ))}
      </SidebarContent>
    </Sidebar>
  );
}

/** The crumbs a generated page adds below its reference's own: a command's parents, an operation's area. */
function useExtraCrumbs(): Crumb[] {
  return useMatches({
    select: (matches) => {
      for (const match of [...matches].reverse()) {
        const crumbs = (match.loaderData as { crumbs?: Crumb[] } | undefined)?.crumbs;
        if (crumbs) return crumbs;
      }
      return [];
    },
  });
}

function DocsTopBar() {
  const pathname = useLocation({ select: (location) => location.pathname });
  const extra = useExtraCrumbs();
  return (
    <header
      role="banner"
      className="sticky top-0 z-(--z-header) flex h-14 shrink-0 items-center gap-2 border-b bg-background/90 px-3 backdrop-blur md:gap-3 md:px-4"
    >
      <SidebarTrigger className="-ml-1 shrink-0" />
      <Trail crumbs={[...docsTrail(pathname), ...extra]} />
      <div className="flex shrink-0 items-center gap-2">
        <ThemeMenu />
        <Button size="sm" asChild>
          <a href="/">Open ferricheck</a>
        </Button>
      </div>
    </header>
  );
}

/**
 * The frame of every docs page: public, with no organization. The same
 * sidebar width, top bar and page box as the app, with the docs' groups
 * where the app's sections are.
 */
export function DocsShell({ children }: { children: ReactNode }) {
  return (
    <DocsValuesProvider>
      <DocsSearchProvider>
        <SidebarProvider style={{ "--sidebar-width": "15rem" } as CSSProperties}>
          <CloseSheetOnNavigate />
          <a
            href="#main"
            className="sr-only z-(--z-toast) rounded-md bg-background px-3 py-2 focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:ring-2 focus:ring-ring"
          >
            Skip to content
          </a>
          <DocsSidebar />
          <SidebarInset className="min-w-0">
            <DocsTopBar />
            <div id="main" tabIndex={-1} className="flex-1 outline-none">
              {children}
            </div>
          </SidebarInset>
        </SidebarProvider>
      </DocsSearchProvider>
    </DocsValuesProvider>
  );
}
