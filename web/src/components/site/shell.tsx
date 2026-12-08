import { Link, useLocation } from "@tanstack/react-router";
import { ArrowRight, Menu, Monitor, Moon, Sun } from "lucide-react";
import { useEffect, useState } from "react";
import type { ReactNode } from "react";
import { useTheme } from "next-themes";
import { cn } from "cn";
import { Logo } from "#/components/app/brand";
import { PRICING, PRODUCT } from "#/components/site/nav";
import { DocsLink } from "#/components/site/parts";
import { Button } from "#/components/ui/button";
import {
  NavigationMenu,
  NavigationMenuContent,
  NavigationMenuItem,
  NavigationMenuLink,
  NavigationMenuList,
  NavigationMenuTrigger,
} from "#/components/ui/navigation-menu";
import { Sheet, SheetContent, SheetDescription, SheetHeader, SheetTitle, SheetTrigger } from "#/components/ui/sheet";

const GITHUB_URL = "https://github.com/salamaashoush/ferricheck";

const NAV_LINK =
  "inline-flex h-9 items-center rounded-md px-3 text-sm text-muted-foreground transition-colors duration-(--duration-fast) hover:text-foreground aria-[current=page]:text-foreground";

function Wordmark() {
  return (
    <Link to="/" className="flex shrink-0 items-center gap-2 rounded-md text-base font-semibold tracking-tight">
      <Logo />
      ferricheck
    </Link>
  );
}

function ProductMenu() {
  return (
    <NavigationMenu viewport={false} className="max-w-none flex-none">
      <NavigationMenuList>
        <NavigationMenuItem>
          <NavigationMenuTrigger className="h-9 bg-transparent px-3 font-normal text-muted-foreground hover:bg-transparent hover:text-foreground focus:bg-transparent data-[state=open]:bg-transparent data-[state=open]:text-foreground data-[state=open]:hover:bg-transparent data-[state=open]:focus:bg-transparent">
            Product
          </NavigationMenuTrigger>
          <NavigationMenuContent className="p-2">
            <ul className="grid w-[34rem] grid-cols-2 gap-1">
              {PRODUCT.map((page) => (
                <li key={page.to} className="last:col-span-2">
                  <NavigationMenuLink asChild className="flex-row items-start gap-3 p-3">
                    <Link to={page.to}>
                      <span className="flex size-8 shrink-0 items-center justify-center rounded-md border bg-background">
                        <page.icon className="size-4 text-foreground" />
                      </span>
                      <span className="flex flex-col gap-0.5">
                        <span className="text-sm font-medium text-foreground">{page.title}</span>
                        <span className="type-meta text-muted-foreground">{page.blurb}</span>
                      </span>
                    </Link>
                  </NavigationMenuLink>
                </li>
              ))}
            </ul>
          </NavigationMenuContent>
        </NavigationMenuItem>
      </NavigationMenuList>
    </NavigationMenu>
  );
}

/** The whole navigation on a narrow screen, in a sheet the route closes when it changes. */
function MobileMenu() {
  const [open, setOpen] = useState(false);
  const pathname = useLocation({ select: (location) => location.pathname });
  useEffect(() => setOpen(false), [pathname]);
  return (
    <Sheet open={open} onOpenChange={setOpen}>
      <SheetTrigger asChild>
        <Button variant="ghost" size="icon" aria-label="Menu" className="lg:hidden">
          <Menu />
        </Button>
      </SheetTrigger>
      <SheetContent side="right" className="w-full gap-0 overflow-y-auto sm:max-w-sm">
        <SheetHeader className="border-b">
          <SheetTitle>Menu</SheetTitle>
          <SheetDescription className="sr-only">Every page of the site</SheetDescription>
        </SheetHeader>
        <nav aria-label="Site" className="flex flex-col p-4">
          <p className="px-2 pb-2 type-label text-faint">Product</p>
          {PRODUCT.map((page) => (
            <Link
              key={page.to}
              to={page.to}
              className="flex items-center gap-3 rounded-md px-2 py-2.5 text-base font-medium hover:bg-accent"
            >
              <page.icon className="size-4 text-muted-foreground" />
              {page.title}
            </Link>
          ))}
          <div className="my-3 border-t" />
          <Link to="/self-hosting" className="rounded-md px-2 py-2.5 text-base font-medium hover:bg-accent">
            Self-hosting
          </Link>
          <Link to="/docs" className="rounded-md px-2 py-2.5 text-base font-medium hover:bg-accent">
            Docs
          </Link>
          <Link to={PRICING} className="rounded-md px-2 py-2.5 text-base font-medium hover:bg-accent">
            Pricing
          </Link>
          <a
            href={GITHUB_URL}
            target="_blank"
            rel="noreferrer"
            className="rounded-md px-2 py-2.5 text-base font-medium hover:bg-accent"
          >
            GitHub
          </a>
          <div className="mt-6 grid grid-cols-2 gap-2">
            <Button variant="outline" size="lg" asChild>
              <Link to="/login">Sign in</Link>
            </Button>
            <Button size="lg" asChild>
              <Link to="/signup">Start free</Link>
            </Button>
          </div>
        </nav>
      </SheetContent>
    </Sheet>
  );
}

function SiteHeader() {
  return (
    <header className="sticky top-0 z-(--z-header) border-b bg-background/85 backdrop-blur-md">
      <div className="site-frame site-pad flex h-16 items-center gap-2 !border-x-0">
        <Wordmark />
        <nav aria-label="Site" className="ml-6 hidden items-center lg:flex">
          <ProductMenu />
          <Link to="/self-hosting" className={NAV_LINK}>
            Self-hosting
          </Link>
          <Link to="/docs" className={NAV_LINK}>
            Docs
          </Link>
          <Link to={PRICING} className={NAV_LINK}>
            Pricing
          </Link>
          <a href={GITHUB_URL} target="_blank" rel="noreferrer" className={NAV_LINK}>
            GitHub
          </a>
        </nav>
        <div className="ml-auto flex items-center gap-2">
          <Button variant="ghost" asChild className="hidden text-muted-foreground hover:text-foreground sm:inline-flex">
            <Link to="/login">Sign in</Link>
          </Button>
          <Button asChild>
            <Link to="/signup">Start free</Link>
          </Button>
          <MobileMenu />
        </div>
      </div>
    </header>
  );
}

const THEMES = [
  { value: "system", label: "System", icon: Monitor },
  { value: "light", label: "Light", icon: Sun },
  { value: "dark", label: "Dark", icon: Moon },
] as const;

/** The reader's theme, kept in this browser; nothing is marked chosen until the browser says which. */
function ThemeSwitch() {
  const { theme, setTheme } = useTheme();
  const [mounted, setMounted] = useState(false);
  useEffect(() => setMounted(true), []);
  return (
    <div role="radiogroup" aria-label="Theme" className="inline-flex rounded-full border p-0.5">
      {THEMES.map((option) => {
        const chosen = mounted && (theme ?? "system") === option.value;
        return (
          <button
            key={option.value}
            type="button"
            role="radio"
            aria-checked={chosen}
            aria-label={option.label}
            title={option.label}
            onClick={() => setTheme(option.value)}
            className={cn(
              "inline-flex size-7 items-center justify-center rounded-full text-faint transition-colors duration-(--duration-fast) hover:text-foreground",
              chosen && "bg-accent text-foreground",
            )}
          >
            <option.icon className="size-3.5" />
          </button>
        );
      })}
    </div>
  );
}

const FOOTER_LINK = "text-sm text-muted-foreground transition-colors duration-(--duration-fast) hover:text-foreground";

function FooterColumn({ title, children }: { title: string; children: ReactNode }) {
  return (
    <div className="flex flex-col gap-3">
      <h2 className="text-sm font-medium">{title}</h2>
      <ul className="flex flex-col gap-2.5">{children}</ul>
    </div>
  );
}

function SiteFooter() {
  return (
    <footer className="border-t bg-sunken">
      <div className="site-frame site-pad grid gap-10 py-14 sm:grid-cols-2 lg:grid-cols-[1.4fr_1fr_1fr_1fr_1fr]">
        <div className="flex flex-col items-start gap-4">
          <Wordmark />
          <p className="max-w-xs text-sm text-muted-foreground">
            Monitoring, on-call and status pages that your coding agent operates end to end.
          </p>
          <ThemeSwitch />
        </div>
        <FooterColumn title="Product">
          {PRODUCT.map((page) => (
            <li key={page.to}>
              <Link to={page.to} className={FOOTER_LINK}>
                {page.title}
              </Link>
            </li>
          ))}
          <li>
            <Link to={PRICING} className={FOOTER_LINK}>
              Pricing
            </Link>
          </li>
        </FooterColumn>
        <FooterColumn title="Run it yourself">
          <li>
            <Link to="/self-hosting" className={FOOTER_LINK}>
              Self-hosting
            </Link>
          </li>
          <li>
            <DocsLink path="/docs/self-hosting/deploying" className={FOOTER_LINK}>
              Compose and Helm
            </DocsLink>
          </li>
          <li>
            <DocsLink path="/docs/monitor/private-locations" className={FOOTER_LINK}>
              Private locations
            </DocsLink>
          </li>
          <li>
            <DocsLink path="/docs/monitor/tunnels" className={FOOTER_LINK}>
              Tunnels
            </DocsLink>
          </li>
        </FooterColumn>
        <FooterColumn title="Developers">
          <li>
            <Link to="/docs" className={FOOTER_LINK}>
              Docs
            </Link>
          </li>
          <li>
            <DocsLink path="/docs/get-started/with-an-agent" className={FOOTER_LINK}>
              Quickstart with an agent
            </DocsLink>
          </li>
          <li>
            <DocsLink path="/docs/mcp" className={FOOTER_LINK}>
              MCP tools
            </DocsLink>
          </li>
          <li>
            <DocsLink path="/docs/cli" className={FOOTER_LINK}>
              CLI
            </DocsLink>
          </li>
          <li>
            <DocsLink path="/docs/api" className={FOOTER_LINK}>
              REST API
            </DocsLink>
          </li>
          <li>
            <a href={GITHUB_URL} target="_blank" rel="noreferrer" className={FOOTER_LINK}>
              GitHub
            </a>
          </li>
        </FooterColumn>
        <FooterColumn title="Trust & legal">
          <li>
            <Link to="/security" className={FOOTER_LINK}>
              Security
            </Link>
          </li>
          <li>
            <Link to="/privacy" className={FOOTER_LINK}>
              Privacy
            </Link>
          </li>
          <li>
            <Link to="/terms" className={FOOTER_LINK}>
              Terms
            </Link>
          </li>
          <li>
            <a href={`${GITHUB_URL}/security/advisories/new`} target="_blank" rel="noreferrer" className={FOOTER_LINK}>
              Report a vulnerability
            </a>
          </li>
        </FooterColumn>
      </div>
      <div className="border-t">
        <div className="site-frame site-pad flex flex-col gap-3 py-5 text-sm text-faint sm:flex-row sm:items-center sm:justify-between">
          <p>
            Browser checks, suites and sessions run on{" "}
            <a
              href="https://github.com/salamaashoush/ferridriver"
              className="text-muted-foreground underline-offset-4 hover:text-foreground hover:underline"
            >
              ferridriver
            </a>
            .
          </p>
          <p className="flex gap-5">
            <Link to="/login" className={FOOTER_LINK}>
              Sign in
            </Link>
            <Link to="/signup" className={FOOTER_LINK}>
              Start free
            </Link>
          </p>
        </div>
      </div>
    </footer>
  );
}

/**
 * The frame of every page of the public site: the skip link, the header
 * with the product menu, the page, the footer. A page under the `_site`
 * layout route gets it from there; the landing page at `/` wraps itself.
 */
export function SiteShell({ children }: { children: ReactNode }) {
  return (
    <div className="site flex min-h-svh flex-col bg-background">
      <a
        href="#main"
        className="sr-only z-(--z-toast) rounded-md bg-background px-3 py-2 text-sm focus:not-sr-only focus:fixed focus:top-2 focus:left-2 focus:ring-2 focus:ring-ring"
      >
        Skip to content
      </a>
      <SiteHeader />
      <main id="main" tabIndex={-1} className="flex-1 outline-none">
        {children}
      </main>
      <SiteFooter />
    </div>
  );
}

/** The two calls to action every page ends its opening and its close with. */
export function StartActions({ secondary, className }: { secondary?: ReactNode; className?: string }) {
  return (
    <div className={cn("flex flex-wrap items-center gap-3", className)}>
      <Button size="lg" asChild>
        <Link to="/signup">
          Start free <ArrowRight />
        </Link>
      </Button>
      {secondary}
    </div>
  );
}
