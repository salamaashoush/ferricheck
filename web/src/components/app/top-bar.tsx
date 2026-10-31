import { Link, useMatches, useNavigate } from "@tanstack/react-router";
import {
  CalendarClock,
  ChevronDown,
  CircleAlert,
  FolderPlus,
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
import { useRights } from "#/hooks/use-rights";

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

/**
 * One menu for making anything: pages for long forms, a list page's dialog
 * for short ones. It offers only what the caller may make, and shows not at
 * all when that is nothing.
 */
function CreateMenu({ org, project }: { org: string; project?: string }) {
  const navigate = useNavigate();
  const can = useRights(org);
  const checks = project !== undefined && can.project(project, "checks.edit");
  const incidents = project !== undefined && can.project(project, "incidents.respond");
  const monitoring = checks || incidents;
  const communicate = can.org("status_pages.edit") || can.org("alerts.edit");
  const organization = can.org("projects.create") || can.org("members.manage") || can.org("keys.manage");
  if (!monitoring && !communicate && !organization) return null;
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
        {monitoring && (
          <>
            <DropdownMenuLabel className="type-label text-faint">Monitoring</DropdownMenuLabel>
            {checks && (
              <DropdownMenuItem
                onSelect={() => navigate({ to: "/$org/$project/checks/new", params: { org, project } })}
              >
                <ListChecks />
                Check
              </DropdownMenuItem>
            )}
            {incidents && (
              <DropdownMenuItem
                onSelect={() =>
                  navigate({ to: "/$org/$project/incidents", params: { org, project }, search: { create: true } })
                }
              >
                <CircleAlert />
                Incident…
              </DropdownMenuItem>
            )}
            {checks && (
              <>
                <DropdownMenuItem
                  onSelect={() =>
                    navigate({ to: "/$org/$project/drafts", params: { org, project }, search: { create: true } })
                  }
                >
                  <Sparkles />
                  AI draft…
                </DropdownMenuItem>
                <DropdownMenuItem
                  onSelect={() =>
                    navigate({
                      to: "/$org/$project/sessions",
                      params: { org, project },
                      search: { create: true, preset: "recording" },
                    })
                  }
                >
                  <Video />
                  Recording…
                </DropdownMenuItem>
              </>
            )}
          </>
        )}
        {communicate && (
          <>
            {monitoring && <DropdownMenuSeparator />}
            <DropdownMenuLabel className="type-label text-faint">Communicate</DropdownMenuLabel>
            {can.org("status_pages.edit") && (
              <DropdownMenuItem
                onSelect={() => navigate({ to: "/$org/status-pages", params: { org }, search: { create: true } })}
              >
                <Megaphone />
                Status page…
              </DropdownMenuItem>
            )}
            {can.org("alerts.edit") && (
              <DropdownMenuItem onSelect={() => navigate({ to: "/$org/maintenance/new", params: { org } })}>
                <CalendarClock />
                Maintenance window
              </DropdownMenuItem>
            )}
          </>
        )}
        {organization && (
          <>
            {(monitoring || communicate) && <DropdownMenuSeparator />}
            <DropdownMenuLabel className="type-label text-faint">Organization</DropdownMenuLabel>
            {can.org("projects.create") && (
              <DropdownMenuItem
                onSelect={() => navigate({ to: "/$org/projects", params: { org }, search: { create: true } })}
              >
                <FolderPlus />
                Project…
              </DropdownMenuItem>
            )}
            {can.org("members.manage") && (
              <DropdownMenuItem
                onSelect={() => navigate({ to: "/$org/settings/members", params: { org }, search: { create: true } })}
              >
                <UserPlus />
                Invite member…
              </DropdownMenuItem>
            )}
            {can.org("keys.manage") && (
              <DropdownMenuItem
                onSelect={() => navigate({ to: "/$org/settings/api-keys", params: { org }, search: { create: true } })}
              >
                <KeyRound />
                API key…
              </DropdownMenuItem>
            )}
          </>
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}

/** The trail's separator: a slash, as a path reads, quieter than the names around it. */
function Slash() {
  return (
    <li role="presentation" aria-hidden className="hidden shrink-0 text-border-strong select-none md:block">
      /
    </li>
  );
}

/**
 * Where the page sits, read from the start edge: each ancestor a link, the
 * page itself the last item and not a link. Names truncate at a fixed width
 * with the full name in a tooltip; below `md` only the page shows.
 */
export function Breadcrumbs({ items }: { items?: { label: string; to: string }[] }) {
  const matched = useCrumbs();
  const crumbs = items ? items.map((item) => ({ ...item, id: item.label })) : matched;
  return (
    <nav aria-label="Breadcrumb" className="min-w-0 flex-1">
      <ol className="flex min-w-0 items-center gap-2">
        {crumbs.map((crumb, i) => {
          const last = i === crumbs.length - 1;
          return (
            <Fragment key={crumb.id}>
              {i > 0 && <Slash />}
              <li className={cn("flex min-w-0 items-center", !last && "hidden md:flex")}>
                {last ? (
                  <span aria-current="page" title={crumb.label} className="truncate font-medium text-foreground">
                    {crumb.label}
                  </span>
                ) : (
                  <Link
                    to={crumb.to}
                    activeOptions={{ exact: true }}
                    title={crumb.label}
                    className="max-w-48 truncate rounded-sm text-muted-foreground transition-colors hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
                  >
                    {crumb.label}
                  </Link>
                )}
              </li>
            </Fragment>
          );
        })}
      </ol>
    </nav>
  );
}

/**
 * The bar over every app page, 56px like the sidebar's header so their
 * bottom lines meet: the sidebar toggle and the breadcrumb from the start,
 * what is global (the live indicator, Create) at the end.
 */
export function TopBar({ org, project, live }: { org: string; project?: string; live: boolean }) {
  return (
    <header className="sticky top-0 z-(--z-header) flex h-14 shrink-0 items-center gap-3 border-b bg-background/90 px-3 backdrop-blur md:px-4">
      <SidebarTrigger className="-ml-1 shrink-0" />
      <Separator orientation="vertical" className="shrink-0 data-[orientation=vertical]:h-4" />
      <Breadcrumbs />
      <div className="flex shrink-0 items-center gap-3">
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
        <CreateMenu org={org} project={project} />
      </div>
    </header>
  );
}
