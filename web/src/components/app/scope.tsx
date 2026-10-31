import { Link, useNavigate } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { ChevronDown } from "lucide-react";
import type { ReactNode } from "react";
import { z } from "zod";
import type { Schemas } from "#/api/client";
import { projectsQuery } from "#/api/queries";
import { Truncate, aboveRowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { FacetFilter } from "#/components/app/filter-bar";
import { StatusDot, projectTone } from "#/components/app/status";
import { useRights } from "#/hooks/use-rights";
import type { ProjectAction } from "#/hooks/use-rights";
import { Button } from "#/components/ui/button";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";

/**
 * The Project facet of an organization-level section, in the URL as
 * `?project=web&project=payments`.
 */
export const projectFacet = z.array(z.string()).optional().catch(undefined);

/** The facet a section filters by: none inside a project, whose path already names it. */
export function facetOf(project: string | null, value: readonly string[] | undefined): string[] {
  return project ? [] : [...(value ?? [])];
}

/** Each project's name by slug, for the Project column of organization-level lists. */
export function useProjectNames(org: string) {
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  return new Map(projects.map((p) => [p.slug, p.name]));
}

/** The Project column of an organization-level list: the row's project, linking to its overview. */
export function projectColumn<T>(
  org: string,
  names: Map<string, string>,
  slugOf: (row: T) => string | null | undefined,
  options: { hideBelow?: Column<T>["hideBelow"]; empty?: ReactNode } = {},
): Column<T> {
  return {
    id: "project",
    header: "Project",
    width: "w-40 max-w-40",
    hideBelow: options.hideBelow ?? "md",
    cell: (row) => {
      const slug = slugOf(row);
      if (!slug) return options.empty ?? null;
      return (
        <Link
          to="/$org/$project"
          params={{ org, project: slug }}
          className={`block truncate text-muted-foreground hover:text-foreground ${aboveRowLink}`}
        >
          <Truncate>{names.get(slug) ?? slug}</Truncate>
        </Link>
      );
    },
  };
}

/** Narrows an organization-level list to some projects; shown when there is more than one to choose from. */
export function ProjectFilter({
  org,
  value,
  onChange,
}: {
  org: string;
  value: readonly string[];
  onChange: (value: string[] | undefined) => void;
}) {
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  if (projects.length < 2) return null;
  return (
    <FacetFilter
      title="Project"
      options={projects.map((p) => ({ value: p.slug, label: p.name }))}
      value={value}
      onChange={(next) => onChange(next.length > 0 ? next : undefined)}
    />
  );
}

/**
 * The projects in which the caller may take `action`, live ones only, for
 * a "New…" made at organization level, which asks which project.
 */
export function useProjectsWhere(org: string, action: ProjectAction): Schemas["Project"][] {
  return useRights(org)
    .projectsWhere(action)
    .filter((p) => !p.archivedAt);
}

/**
 * A page's "New …" action. Inside a project it opens there; at organization
 * level it asks which project when the caller may make one in several, and
 * shows not at all when in none.
 */
export function NewInProject({
  org,
  project,
  action,
  label,
  icon,
  open,
  href,
  size,
}: {
  org: string;
  project: string | null;
  action: ProjectAction;
  label: string;
  icon: ReactNode;
  /** `sm` in a panel's toolbar, beside its filters. */
  size?: "sm";
  /** Opens the form in `project`: a dialog on this page. */
  open?: (project: string) => void;
  /** Or the form's own page in `project`. */
  href?: (project: string) => string;
}) {
  const can = useRights(org);
  const navigate = useNavigate();
  const choices = useProjectsWhere(org, action);
  const one = (slug: string) =>
    href ? (
      <Button asChild size={size}>
        <Link to={href(slug)}>
          {icon} {label}
        </Link>
      </Button>
    ) : (
      <Button size={size} onClick={() => open?.(slug)}>
        {icon} {label}
      </Button>
    );
  if (project) return can.project(project, action) ? one(project) : null;
  if (choices.length === 0) return null;
  if (choices.length === 1) return one(choices[0]!.slug);
  return (
    <DropdownMenu>
      <DropdownMenuTrigger asChild>
        <Button size={size}>
          {icon} {label}
          <ChevronDown className="-mr-0.5" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="min-w-56">
        <DropdownMenuLabel className="type-label text-faint">In which project?</DropdownMenuLabel>
        {choices.map((p) => (
          <DropdownMenuItem
            key={p.id}
            onSelect={() => (href ? void navigate({ to: href(p.slug) }) : open?.(p.slug))}
            className="gap-2.5"
          >
            <StatusDot tone={projectTone(p.status)} />
            <span className="truncate">{p.name}</span>
          </DropdownMenuItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
