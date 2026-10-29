import { Link, useMatches, useNavigate } from "@tanstack/react-router";
import {
  CalendarClock,
  ChevronDown,
  ChevronRight,
  CircleAlert,
  KeyRound,
  ListChecks,
  Megaphone,
  Plus,
  Sparkles,
  UserPlus,
  Video,
} from "lucide-react";
import { Fragment } from "react";
import { cn } from "cn";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import { Separator } from "#/components/ui/separator";
import { SidebarTrigger } from "#/components/ui/sidebar";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";

/**
 * Breadcrumbs come from the matched routes: a section route names itself in
 * `staticData.crumb`, and a detail route returns `{ crumb }` from its loader,
 * so the trail renders on the server with the object's real name.
 */
function useCrumbs() {
  return useMatches({
    select: (matches) =>
      matches.flatMap((match) => {
        const crumb =
          (match.loaderData as { crumb?: string } | undefined)?.crumb ?? match.staticData.crumb ?? undefined;
        return crumb ? [{ label: crumb, to: match.pathname, id: match.id }] : [];
      }),
  });
}

type Role = "owner" | "admin" | "member" | "viewer" | string;

/** One menu for making anything: pages for long forms, a list page's dialog for short ones. */
function CreateMenu({ org, role }: { org: string; role: Role }) {
  const navigate = useNavigate();
  const admin = role === "owner" || role === "admin";
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button size="sm">
          <Plus />
          <span className="hidden sm:inline">Create</span>
          <ChevronDown className="-mr-0.5 hidden sm:block" />
          <span className="sr-only sm:hidden">Create</span>
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="min-w-56">
        <DropdownMenuLabel className="type-label text-faint">Monitoring</DropdownMenuLabel>
        <DropdownMenuItem onSelect={() => navigate({ to: "/$org/checks/new", params: { org } })}>
          <ListChecks />
          Check
        </DropdownMenuItem>
        <DropdownMenuItem
          onSelect={() => navigate({ to: "/$org/incidents", params: { org }, search: { create: true } })}
        >
          <CircleAlert />
          Incident…
        </DropdownMenuItem>
        <DropdownMenuItem onSelect={() => navigate({ to: "/$org/drafts", params: { org }, search: { create: true } })}>
          <Sparkles />
          AI draft…
        </DropdownMenuItem>
        <DropdownMenuItem
          onSelect={() => navigate({ to: "/$org/recordings", params: { org }, search: { create: true } })}
        >
          <Video />
          Recording…
        </DropdownMenuItem>
        <DropdownMenuSeparator />
        <DropdownMenuLabel className="type-label text-faint">Communicate</DropdownMenuLabel>
        <DropdownMenuItem
          onSelect={() => navigate({ to: "/$org/status-pages", params: { org }, search: { create: true } })}
        >
          <Megaphone />
          Status page…
        </DropdownMenuItem>
        <DropdownMenuItem onSelect={() => navigate({ to: "/$org/maintenance/new", params: { org } })}>
          <CalendarClock />
          Maintenance window
        </DropdownMenuItem>
        {admin && (
          <>
            <DropdownMenuSeparator />
            <DropdownMenuLabel className="type-label text-faint">Organization</DropdownMenuLabel>
            <DropdownMenuItem
              onSelect={() => navigate({ to: "/$org/settings/members", params: { org }, search: { create: true } })}
            >
              <UserPlus />
              Invite member…
            </DropdownMenuItem>
            <DropdownMenuItem
              onSelect={() => navigate({ to: "/$org/settings/api-keys", params: { org }, search: { create: true } })}
            >
              <KeyRound />
              API key…
            </DropdownMenuItem>
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

export function TopBar({ org, role, live }: { org: string; role: Role; live: boolean }) {
  const crumbs = useCrumbs();
  return (
    <header className="sticky top-0 z-(--z-header) grid h-14 shrink-0 grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-3 border-b bg-background/90 px-3 backdrop-blur md:grid-cols-[1fr_auto_1fr] md:px-4">
      <div className="flex items-center gap-2">
        <SidebarTrigger />
        <Separator orientation="vertical" className="hidden h-4 md:block" />
      </div>
      <nav aria-label="Breadcrumb" className="min-w-0 md:max-w-[60vw]">
        <ol className="flex min-w-0 items-center gap-1.5 md:justify-center">
          {crumbs.map((crumb, i) => {
            const last = i === crumbs.length - 1;
            return (
              <Fragment key={crumb.id}>
                {i > 0 && <ChevronRight aria-hidden className="hidden size-3.5 shrink-0 text-faint sm:block" />}
                <li className={cn("min-w-0", !last && "hidden shrink-0 sm:block")}>
                  {last ? (
                    <span aria-current="page" className="block truncate font-medium">
                      {crumb.label}
                    </span>
                  ) : (
                    <Link to={crumb.to} className="text-muted-foreground hover:text-foreground">
                      {crumb.label}
                    </Link>
                  )}
                </li>
              </Fragment>
            );
          })}
        </ol>
      </nav>
      <div className="flex items-center justify-end gap-3">
        <Tooltip>
          <TooltipTrigger asChild>
            <span className="hidden items-center gap-1.5 type-meta text-muted-foreground lg:flex" tabIndex={0}>
              <span aria-hidden className={cn("size-1.5 rounded-full", live ? "bg-ok" : "bg-neutral")} />
              {live ? "Live" : "Connecting"}
            </span>
          </TooltipTrigger>
          <TooltipContent>
            {live ? "Results update as they arrive." : "Waiting for the event stream; data refreshes on navigation."}
          </TooltipContent>
        </Tooltip>
        {role !== "viewer" && <CreateMenu org={org} role={role} />}
      </div>
    </header>
  );
}
