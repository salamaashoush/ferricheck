import { useLinkProps } from "@tanstack/react-router";
import { Fragment } from "react";
import type { ReactNode } from "react";
import { cn } from "cn";
import type { Crumb } from "#/lib/trail";

/** A segment of the trail that leads up: never marked current, since the last segment is. */
function CrumbLink({ to, label }: { to: string; label: string }) {
  const { "aria-current": _current, ...props } = useLinkProps({ to, activeOptions: { exact: true } });
  return (
    <a
      {...props}
      title={label}
      className="max-w-48 truncate rounded-sm text-muted-foreground transition-colors hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
    >
      {label}
    </a>
  );
}

/** The trail's separator: a slash, as a path reads, quieter than the names around it. */
function Slash({ always = false }: { always?: boolean }) {
  return (
    <li
      role="presentation"
      aria-hidden
      className={cn("shrink-0 text-border-strong select-none", always ? "block" : "hidden md:block")}
    >
      /
    </li>
  );
}

/**
 * Where the page sits, read from the start edge after `lead`: each segment
 * a link but the last, the page itself. Below `md` only the page shows
 * beside the lead.
 */
export function Trail({ crumbs, lead }: { crumbs: Crumb[]; lead?: ReactNode }) {
  return (
    <nav aria-label="Breadcrumb" className="min-w-0 flex-1">
      <ol className="flex min-w-0 items-center gap-1.5 md:gap-2">
        {lead && <li className="flex min-w-0 shrink items-center">{lead}</li>}
        {crumbs.map((crumb, i) => {
          const last = i === crumbs.length - 1;
          return (
            <Fragment key={crumb.id}>
              {(lead || i > 0) && <Slash always={Boolean(lead) && last} />}
              <li className={cn("flex min-w-0 items-center", !last && "hidden md:flex")}>
                {last ? (
                  <span aria-current="page" title={crumb.label} className="truncate font-medium text-foreground">
                    {crumb.label}
                  </span>
                ) : (
                  <CrumbLink to={crumb.to} label={crumb.label} />
                )}
              </li>
            </Fragment>
          );
        })}
      </ol>
    </nav>
  );
}
