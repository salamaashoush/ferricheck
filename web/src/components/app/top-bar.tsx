import { Link, useMatches } from "@tanstack/react-router";
import { ChevronRight } from "lucide-react";
import { Fragment } from "react";
import { cn } from "cn";
import { CommandMenu } from "#/components/app/command-menu";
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

export function TopBar({ org, live }: { org: string; live: boolean }) {
  const crumbs = useCrumbs();
  return (
    <header className="sticky top-0 z-(--z-header) flex h-12 shrink-0 items-center gap-2 border-b bg-background/90 px-4 backdrop-blur md:px-6">
      <SidebarTrigger className="-ml-1.5 md:hidden" />
      <nav aria-label="Breadcrumb" className="min-w-0 flex-1">
        <ol className="flex min-w-0 items-center gap-1.5">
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
      <Tooltip>
        <TooltipTrigger asChild>
          <span className="hidden items-center gap-1.5 type-meta text-faint sm:flex" tabIndex={0}>
            <span aria-hidden className={cn("size-1.5 rounded-full", live ? "bg-ok" : "bg-neutral")} />
            {live ? "Live" : "Connecting"}
          </span>
        </TooltipTrigger>
        <TooltipContent>
          {live ? "Results update as they arrive." : "Waiting for the event stream; data refreshes on navigation."}
        </TooltipContent>
      </Tooltip>
      <CommandMenu org={org} />
    </header>
  );
}
