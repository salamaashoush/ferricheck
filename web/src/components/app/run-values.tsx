import { Link } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { Lock } from "lucide-react";
import type { Schemas } from "#/api/client";
import { orgQuery, projectsQuery } from "#/api/queries";
import { DataTable, Truncate } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import type { Difference } from "#/components/app/run/common";
import { Timestamp } from "#/components/app/time";
import { findProject } from "#/lib/projects";

type RunValue = Schemas["RunValue"];

/** Where a run's value of a name came from, in words. */
export function sourceLabel(value: RunValue, environment: string | null | undefined, project: string, org: string) {
  switch (value.source) {
    case "test":
      return "The test's own value";
    case "check":
      return "The check's own value";
    case "environment":
      return environment ?? "Its environment";
    case "project":
      return project;
    case "organization":
      return org;
    default:
      return "Nothing defines it";
  }
}

/** A plain value, a secret's version, or that nothing defined it. */
function ValueCell({ value }: { value: RunValue }) {
  if (!value.source) return <span className="text-bad-foreground">Not defined</span>;
  if (value.kind === "secret")
    return (
      <span className="inline-flex min-w-0 items-center gap-1.5 text-muted-foreground">
        <Lock className="size-3.5 shrink-0" aria-hidden />
        <span className="truncate">{value.version ? `Secret, version ${value.version}` : "Secret"}</span>
      </span>
    );
  return <Truncate className="font-mono type-meta">{value.value}</Truncate>;
}

/**
 * The values a run read, or a check reads now: one row per name, where it
 * came from, the value or version, and when that version was set. A name
 * links to the variable it came from.
 */
export function ValuesTable({
  org,
  project,
  label,
  environment,
  values,
  changed,
}: {
  org: string;
  project: string;
  label: string;
  environment: string | null | undefined;
  values: (RunValue & { changed?: boolean })[];
  /** Marks rows whose value differs from what the check's last run read. */
  changed?: boolean;
}) {
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const projectName = findProject(projects, project)?.name ?? project;
  const columns: Column<RunValue & { changed?: boolean }>[] = [
    {
      id: "name",
      header: "Name",
      width: "w-64 max-w-64",
      cell: (value) =>
        value.variableId ? (
          <Link
            to={value.source === "organization" ? "/$org/variables" : "/$org/$project/variables"}
            params={{ org, project }}
            search={{ value: value.variableId }}
            className="block truncate font-mono type-meta font-medium text-link hover:underline"
          >
            {value.name}
          </Link>
        ) : (
          <Truncate className="font-mono type-meta font-medium">{value.name}</Truncate>
        ),
    },
    { id: "value", header: "Value", grow: true, cell: (value) => <ValueCell value={value} /> },
    {
      id: "from",
      header: "From",
      width: "w-48 max-w-48",
      cell: (value) => (
        <Truncate className={value.source === "environment" ? "font-mono type-meta" : undefined}>
          {sourceLabel(value, environment, projectName, organization.name)}
        </Truncate>
      ),
    },
    ...(changed
      ? [
          {
            id: "changed",
            header: "Since the last run",
            width: "w-40",
            hideBelow: "md" as const,
            cell: (value: RunValue & { changed?: boolean }) =>
              value.changed ? <span className="text-warn-foreground">Changed</span> : null,
          },
        ]
      : []),
    {
      id: "set",
      header: "Set",
      align: "end",
      hideBelow: "md",
      cell: (value) => (value.setAt ? <Timestamp iso={value.setAt} className="text-muted-foreground" /> : null),
    },
  ];
  return <DataTable label={label} rows={values} rowKey={(value) => value.name} columns={columns} empty={null} />;
}

/** What a value change from the last pass reads like, one sentence each. */
export function valueDifferences(changes: Schemas["ValueChange"][]): Difference[] {
  const described = (value: RunValue) =>
    value.kind === "secret" ? `secret version ${value.version ?? "?"}` : `"${value.value ?? ""}"`;
  return changes.map((change) => {
    const { before, after } = change;
    const name = <span className="font-mono type-meta">{change.name}</span>;
    if (after && !after.source)
      return { kind: "removed", text: <>{name} is no longer defined, so the run was not sent.</> };
    if (!before?.source && after?.source)
      return { kind: "added", tone: "neutral", text: <>The run read {name} for the first time.</> };
    if (before && after && before.variableId === after.variableId && after.kind === "secret")
      return {
        kind: "changed",
        text: (
          <>
            {name} was replaced: version {before.version} then, version {after.version} now
            {after.setAt && (
              <>
                , set <Timestamp iso={after.setAt} />
              </>
            )}
            .
          </>
        ),
      };
    if (before && after)
      return {
        kind: "changed",
        text: (
          <>
            {name} read {described(before)} from the {before.source} then, {described(after)} from the {after.source}{" "}
            now.
          </>
        ),
      };
    return { kind: "changed", tone: "neutral", text: <>{name} is no longer read.</> };
  });
}
