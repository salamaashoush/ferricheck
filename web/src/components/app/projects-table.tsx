import { Link } from "@tanstack/react-router";
import type { Schemas } from "#/api/client";
import { DataTable, rowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { PROJECT_STATUS_ORDER, StatusBadge, StatusDot, statusLabel } from "#/components/app/status";
import { Timestamp } from "#/components/app/time";
import { cn } from "cn";
import { Badge } from "#/components/ui/badge";
import { count } from "#/lib/format";

type Project = Schemas["Project"];

export const ROLE_LABEL: Record<Schemas["ProjectRole"], string> = {
  admin: "Admin",
  member: "Member",
  viewer: "Viewer",
};

/** Worst status first, then by name, so the projects that need a look lead. */
export function sortProjects(projects: Project[]): Project[] {
  return [...projects].sort(
    (a, b) =>
      PROJECT_STATUS_ORDER.indexOf(a.status) - PROJECT_STATUS_ORDER.indexOf(b.status) || a.name.localeCompare(b.name),
  );
}

function plural(n: number, word: string) {
  return `${count(n)} ${word}${n === 1 ? "" : "s"}`;
}

/** Checks passing now out of every check the project has. */
export function checksPassing(project: Project) {
  const { checks, failingChecks, degradedChecks, pausedChecks } = project.counts;
  return { passing: Math.max(0, checks - failingChecks - degradedChecks - pausedChecks), total: checks };
}

/** The project's newest suite run: its status and when. */
export function LastSuiteRun({ project }: { project: Project }) {
  const run = project.lastSuiteRun;
  if (!run) return <span className="text-faint">No suite run</span>;
  return (
    <span className="inline-flex min-w-0 items-center gap-1.5 text-muted-foreground">
      <StatusDot status={run.status} />
      <span className="truncate">
        {statusLabel(run.status)}
        {run.branch && <span className="font-mono type-meta"> {run.branch}</span>}
      </span>
      <Timestamp iso={run.createdAt} className="shrink-0 text-faint" />
    </span>
  );
}

export function projectColumns(org: string, { role = true }: { role?: boolean } = {}): Column<Project>[] {
  return [
    {
      id: "status",
      header: "Status",
      width: "w-28",
      cell: (p) => <StatusBadge status={p.status} />,
    },
    {
      id: "name",
      header: "Project",
      grow: true,
      cell: (p) => (
        <span className="flex min-w-0 items-baseline gap-2">
          <Link to="/$org/$project" params={{ org, project: p.slug }} className={`truncate font-medium ${rowLink}`}>
            {p.name}
          </Link>
          <span className="hidden truncate font-mono type-meta text-faint sm:inline">{p.slug}</span>
          {p.archivedAt && (
            <Badge variant="outline" className="self-center">
              Archived
            </Badge>
          )}
        </span>
      ),
    },
    {
      id: "checks",
      header: "Checks passing",
      align: "end",
      width: "w-36",
      cell: (p) => {
        const { passing, total } = checksPassing(p);
        return (
          <span className={cn("tabular-nums", passing < total ? "text-foreground" : "text-muted-foreground")}>
            {count(passing)} of {count(total)}
          </span>
        );
      },
    },
    {
      id: "incidents",
      header: "Open incidents",
      align: "end",
      hideBelow: "sm",
      width: "w-32",
      cell: (p) =>
        p.counts.openIncidents > 0 ? (
          <span className="text-bad-foreground tabular-nums">{count(p.counts.openIncidents)}</span>
        ) : (
          <span className="text-faint tabular-nums">0</span>
        ),
    },
    {
      id: "suites",
      header: "Latest suite run",
      hideBelow: "md",
      width: "w-64 max-w-64",
      cell: (p) => <LastSuiteRun project={p} />,
    },
    ...(role
      ? [
          {
            id: "role",
            header: "Your role",
            hideBelow: "lg" as const,
            width: "w-28",
            cell: (p: Project) => <span className="text-muted-foreground">{ROLE_LABEL[p.role]}</span>,
          },
        ]
      : []),
  ];
}

/** A one-line account of a failing or degraded project, for the overview's status line. */
export function projectTrouble(project: Project): string {
  const { failingChecks, failingSuites, degradedChecks, openIncidents } = project.counts;
  const parts = [
    failingChecks > 0 && plural(failingChecks, "check"),
    failingSuites > 0 && plural(failingSuites, "suite"),
    failingChecks === 0 && failingSuites === 0 && degradedChecks > 0 && `${count(degradedChecks)} degraded`,
    failingChecks === 0 &&
      failingSuites === 0 &&
      degradedChecks === 0 &&
      openIncidents > 0 &&
      plural(openIncidents, "incident"),
  ].filter(Boolean);
  return `${project.name} (${parts.join(", ")})`;
}

export function ProjectsTable({
  org,
  projects,
  empty,
  role,
}: {
  org: string;
  projects: Project[];
  empty: React.ReactNode;
  role?: boolean;
}) {
  return (
    <DataTable
      label="Projects"
      rows={sortProjects(projects)}
      rowKey={(p) => p.id}
      columns={projectColumns(org, { role })}
      empty={empty}
    />
  );
}
