import { Link, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useRef, useState } from "react";
import type { ReactNode } from "react";
import { Braces, FileJson, KeyRound, Layers, Lock, Pencil, Plus, Trash2, Upload } from "lucide-react";
import { z } from "zod";
import { cn } from "cn";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import {
  browserFilesQuery,
  environmentsQuery,
  keys,
  orgBrowserFilesQuery,
  orgEnvironmentsQuery,
  orgQuery,
  projectsQuery,
  secretsQuery,
  variablesQuery,
} from "#/api/queries";
import { DataTable, LoadMore, Truncate, aboveRowLink } from "#/components/app/data-table";
import type { Column } from "#/components/app/data-table";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { FacetFilter } from "#/components/app/filter-bar";
import { plural } from "#/components/app/locations";
import { Section } from "#/components/app/page";
import { size } from "#/components/app/run/common";
import {
  NewInProject,
  ProjectFilter,
  facetOf,
  projectColumn,
  projectFacet,
  useProjectNames,
} from "#/components/app/scope";
import { Timestamp } from "#/components/app/time";
import { SegmentedControl } from "#/components/app/toolbar";
import { useAction } from "#/hooks/use-action";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { useRights } from "#/hooks/use-rights";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Switch } from "#/components/ui/switch";
import { Textarea } from "#/components/ui/textarea";
import { Tooltip, TooltipContent, TooltipTrigger } from "#/components/ui/tooltip";
import { count } from "#/lib/format";

type Kind = "variable" | "secret";

type Value = {
  id: string;
  name: string;
  /** A variable's value; a secret's is never sent. */
  value?: string;
  projectId?: string | null;
  environmentId?: string | null;
  updatedAt: string;
};

const NOUN: Record<Kind, { one: string; many: string; title: string }> = {
  variable: { one: "variable", many: "variables", title: "Variable" },
  secret: { one: "secret", many: "secrets", title: "Secret" },
};

/** Every environment of a project at once, as a value's scope. */
const EVERY = "";

/** `UPPER_SNAKE_CASE` as it is typed, which secret and variable names must be. */
function valueName(text: string) {
  return text.toUpperCase().replace(/[^A-Z0-9_]/g, "_");
}

/** Lowercase letters, digits, dashes and underscores, as `deploy --environment` names it. */
function environmentName(text: string) {
  return text.toLowerCase().replace(/[^a-z0-9_-]/g, "-");
}

const reads = (
  <>
    as <code className="font-mono type-meta">{"{{NAME}}"}</code> or{" "}
    <code className="font-mono type-meta">process.env.NAME</code>
  </>
);

export const valuesSearch = z.object({
  create: z.boolean().optional(),
  environment: z.string().optional(),
});
export type ValuesSearch = z.infer<typeof valuesSearch>;

export const projectListSearch = z.object({ create: z.boolean().optional(), project: projectFacet });
export type ProjectListSearch = z.infer<typeof projectListSearch>;

/** A password field drops line breaks, which PEM keys and certificates need, so those get a text area. */
function ValueInput({
  id,
  kind,
  value,
  onChange,
  multiline,
}: {
  id: string;
  kind: Kind;
  value: string;
  onChange: (value: string) => void;
  multiline: boolean;
}) {
  return (
    <DialogField name="value">
      {(error) =>
        multiline ? (
          <Textarea
            id={id}
            rows={5}
            spellCheck={false}
            placeholder="-----BEGIN PRIVATE KEY-----"
            className="max-h-60 font-mono type-meta"
            value={value}
            onChange={(e) => onChange(e.target.value)}
            autoComplete="off"
            aria-invalid={Boolean(error) || undefined}
          />
        ) : (
          <Input
            id={id}
            type={kind === "secret" ? "password" : "text"}
            placeholder={kind === "secret" ? "Never shown again" : "https://staging.example.com"}
            value={value}
            onChange={(e) => onChange(e.target.value)}
            className="font-mono"
            autoComplete="off"
            spellCheck={false}
            aria-invalid={Boolean(error) || undefined}
          />
        )
      }
    </DialogField>
  );
}

function Multiline({ id, checked, onChange }: { id: string; checked: boolean; onChange: (on: boolean) => void }) {
  return (
    <Field orientation="horizontal">
      <Switch id={id} checked={checked} onCheckedChange={onChange} />
      <FieldLabel htmlFor={id} className="font-normal">
        Several lines, such as a private key or certificate
      </FieldLabel>
    </Field>
  );
}

const invalidatesValues = (org: string) => [
  [...keys.org(org), "variables"],
  [...keys.org(org), "secrets"],
  [...keys.org(org), "environments"],
];

/** Adds a variable or a secret: the organization's, or a project's for every environment or one. */
function AddValueDialog({
  org,
  kind,
  project,
  environments,
  environment,
  open,
  onOpenChange,
}: {
  org: string;
  kind: Kind;
  project: string | null;
  environments: Schemas["Environment"][];
  /** The environment chosen when it opens, by name. */
  environment?: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [name, setName] = useState("");
  const [value, setValue] = useState("");
  const [multiline, setMultiline] = useState(false);
  const preset = environments.find((e) => e.name === environment)?.id ?? EVERY;
  const [scope, setScope] = useState(preset);
  const create = useAction(
    () => {
      const body = { name, value };
      if (!project)
        return kind === "secret"
          ? unwrap(api.POST("/api/v1/orgs/{org}/secrets", { params: { path: { org } }, body }))
          : unwrap(api.POST("/api/v1/orgs/{org}/variables", { params: { path: { org } }, body }));
      const params = { path: { org, project } };
      const scoped = { ...body, environmentId: scope || null };
      return kind === "secret"
        ? unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/secrets", { params, body: scoped }))
        : unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/variables", { params, body: scoped }));
    },
    { success: `${NOUN[kind].title} ${name} added`, invalidates: invalidatesValues(org), inline: true },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setName("");
          setValue("");
          setMultiline(false);
          setScope(preset);
        }
      }}
      title={kind === "secret" ? "Add a secret" : "Add a variable"}
      description={
        kind === "secret"
          ? "Encrypted at rest, never shown again, and scrubbed from every result."
          : "Shown in clear and never redacted, so keep credentials in secrets."
      }
      submitLabel={kind === "secret" ? "Add secret" : "Add variable"}
      errorTitle={kind === "secret" ? "Secret not added" : "Variable not added"}
      submitDisabled={!name.trim() || !value}
      onSubmit={() => create.mutateAsync(undefined)}
    >
      <Field>
        <FieldLabel htmlFor="value-name">Name</FieldLabel>
        <DialogField name="name" description="Capitals, digits and underscores; checks read it by this name.">
          {(error) => (
            <Input
              id="value-name"
              placeholder={kind === "secret" ? "API_TOKEN" : "BASE_URL"}
              value={name}
              onChange={(e) => setName(valueName(e.target.value))}
              className="font-mono"
              autoComplete="off"
              spellCheck={false}
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
      <Field>
        <FieldLabel htmlFor="value-value">Value</FieldLabel>
        <ValueInput id="value-value" kind={kind} value={value} onChange={setValue} multiline={multiline} />
      </Field>
      {kind === "secret" && <Multiline id="value-multiline" checked={multiline} onChange={setMultiline} />}
      {project && environments.length > 0 && (
        <Field>
          <FieldLabel htmlFor="value-environment">Environment</FieldLabel>
          <Select value={scope || "every"} onValueChange={(next) => setScope(next === "every" ? EVERY : next)}>
            <SelectTrigger id="value-environment" className="sm:w-64">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="every">Every environment</SelectItem>
              {environments.map((e) => (
                <SelectItem key={e.id} value={e.id}>
                  <span className="font-mono">{e.name}</span>
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <FieldDescription>
            An environment's value overrides the project's for the checks that run in it.
          </FieldDescription>
        </Field>
      )}
    </FormDialog>
  );
}

/** Edits a variable's value, or replaces a secret's, which is never shown. */
function EditValueDialog({
  org,
  kind,
  project,
  row,
  onOpenChange,
}: {
  org: string;
  kind: Kind;
  project: string | null;
  row: Value | undefined;
  onOpenChange: (open: boolean) => void;
}) {
  const [draft, setDraft] = useState(row?.value ?? "");
  const [multiline, setMultiline] = useState(false);
  const update = useAction(
    () => {
      const id = row?.id ?? "";
      const body = { value: draft };
      if (!project)
        return kind === "secret"
          ? unwrap(api.PUT("/api/v1/orgs/{org}/secrets/{id}", { params: { path: { org, id } }, body }))
          : unwrap(api.PUT("/api/v1/orgs/{org}/variables/{id}", { params: { path: { org, id } }, body }));
      const params = { path: { org, project, id } };
      return kind === "secret"
        ? unwrap(api.PUT("/api/v1/orgs/{org}/projects/{project}/secrets/{id}", { params, body }))
        : unwrap(api.PUT("/api/v1/orgs/{org}/projects/{project}/variables/{id}", { params, body }));
    },
    {
      success: kind === "secret" ? `${row?.name} replaced` : `${row?.name} saved`,
      invalidates: invalidatesValues(org),
      inline: true,
    },
  );
  const secret = kind === "secret";
  return (
    <FormDialog
      open={row !== undefined}
      onOpenChange={onOpenChange}
      title={secret ? `Replace ${row?.name}` : `Edit ${row?.name}`}
      description={
        secret
          ? "The next run of every check that uses it reads the new value. The old one is gone for good."
          : "The next run of every check that reads it gets the new value."
      }
      submitLabel={secret ? "Replace secret" : "Save variable"}
      errorTitle={secret ? "Secret not replaced" : "Variable not saved"}
      submitDisabled={!draft}
      onSubmit={() => update.mutateAsync(undefined)}
    >
      <Field>
        <FieldLabel htmlFor="value-draft">{secret ? "New value" : "Value"}</FieldLabel>
        <ValueInput id="value-draft" kind={kind} value={draft} onChange={setDraft} multiline={multiline} />
      </Field>
      {secret && <Multiline id="value-draft-multiline" checked={multiline} onChange={setMultiline} />}
    </FormDialog>
  );
}

/**
 * The values of one kind as a table: name, value (a secret's never), the
 * environment a project's value is for, and its actions for those who may
 * change it. `overridden` marks a shared name the project sets too.
 */
function ValuesTable({
  org,
  kind,
  project,
  label,
  rows,
  environments,
  editable,
  overridden,
  empty,
}: {
  org: string;
  kind: Kind;
  project: string | null;
  label: string;
  rows: Value[] | undefined;
  environments?: Schemas["Environment"][];
  editable: boolean;
  overridden?: Set<string>;
  empty: ReactNode;
}) {
  const [editing, setEditing] = useState<Value>();
  const remove = useAction(
    (row: Value) => {
      if (!project)
        return kind === "secret"
          ? unwrap(api.DELETE("/api/v1/orgs/{org}/secrets/{id}", { params: { path: { org, id: row.id } } }))
          : unwrap(api.DELETE("/api/v1/orgs/{org}/variables/{id}", { params: { path: { org, id: row.id } } }));
      const params = { path: { org, project, id: row.id } };
      return kind === "secret"
        ? unwrap(api.DELETE("/api/v1/orgs/{org}/projects/{project}/secrets/{id}", { params }))
        : unwrap(api.DELETE("/api/v1/orgs/{org}/projects/{project}/variables/{id}", { params }));
    },
    { success: (_, row) => `${row.name} deleted`, invalidates: invalidatesValues(org), inline: true },
  );
  const environmentName = new Map(environments?.map((e) => [e.id, e.name]) ?? []);
  const columns: Column<Value>[] = [
    {
      id: "name",
      header: "Name",
      width: "w-72 max-w-72",
      cell: (row) => (
        <span className="flex min-w-0 items-center gap-2">
          <Truncate
            className={cn(
              "font-mono type-meta font-medium",
              overridden?.has(row.name) && "text-muted-foreground line-through",
            )}
          >
            {row.name}
          </Truncate>
          {overridden?.has(row.name) && (
            <Badge variant="outline" className="shrink-0">
              Overridden here
            </Badge>
          )}
        </span>
      ),
    },
    {
      id: "value",
      header: "Value",
      grow: true,
      cell: (row) =>
        kind === "secret" ? (
          <span className="inline-flex items-center gap-1.5 text-muted-foreground">
            <Lock className="size-3.5" aria-hidden /> Never shown
          </span>
        ) : (
          <Truncate className="font-mono type-meta">{row.value}</Truncate>
        ),
    },
    ...(environments
      ? [
          {
            id: "environment",
            header: "Environment",
            width: "w-44 max-w-44",
            hideBelow: "md" as const,
            cell: (row: Value) =>
              row.environmentId ? (
                <Truncate className="font-mono type-meta">{environmentName.get(row.environmentId)}</Truncate>
              ) : (
                <span className="text-muted-foreground">Every environment</span>
              ),
          },
        ]
      : []),
    {
      id: "updated",
      header: "Updated",
      align: "end",
      hideBelow: "md",
      cell: (row) => <Timestamp iso={row.updatedAt} className="text-muted-foreground" />,
    },
    ...(editable
      ? [
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: "w-20",
            cell: (row: Value) => (
              <div className="flex justify-end gap-1">
                <Button
                  variant="ghost"
                  size="icon-sm"
                  aria-label={kind === "secret" ? `Replace ${row.name}` : `Edit ${row.name}`}
                  onClick={() => setEditing(row)}
                >
                  <Pencil />
                </Button>
                <ConfirmDialog
                  title={`Delete ${row.name}?`}
                  description="Checks that read it here fall back to a broader scope's value, or fail without one. This cannot be undone."
                  action={kind === "secret" ? "Delete secret" : "Delete variable"}
                  onConfirm={() => remove.mutateAsync(row)}
                >
                  <Button variant="ghost" size="icon-sm" aria-label={`Delete ${row.name}`}>
                    <Trash2 />
                  </Button>
                </ConfirmDialog>
              </div>
            ),
          },
        ]
      : []),
  ];
  return (
    <>
      <DataTable label={label} rows={rows} rowKey={(row) => row.id} empty={empty} columns={columns} />
      <EditValueDialog
        key={editing?.id ?? "none"}
        org={org}
        kind={kind}
        project={project}
        row={editing}
        onOpenChange={(open) => !open && setEditing(undefined)}
      />
    </>
  );
}

const byName = (a: Value, b: Value) => a.name.localeCompare(b.name);

/**
 * The Variables or Secrets tab. At organization level, the values every
 * project's checks read. Inside a project, its own (each for every
 * environment or one), then the organization's in a read-only table of
 * their own, a name the project sets too marked as overridden.
 */
export function ValuesPanel({
  org,
  kind,
  project,
  search,
  onSearch,
}: {
  org: string;
  kind: Kind;
  project: string | null;
  search: ValuesSearch;
  onSearch: (patch: Partial<ValuesSearch>) => void;
}) {
  const can = useRights(org);
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: variables } = useSuspenseQuery(variablesQuery(org, project));
  const { data: secrets } = useSuspenseQuery(secretsQuery(org, project));
  const sharedVariables = useQuery({ ...variablesQuery(org, null), enabled: Boolean(project) }).data;
  const sharedSecrets = useQuery({ ...secretsQuery(org, null), enabled: Boolean(project) }).data;
  const values: Value[] = kind === "secret" ? secrets : variables;
  const shared: Value[] | undefined = kind === "secret" ? sharedSecrets : sharedVariables;
  const environments = useQuery({ ...environmentsQuery(org, project ?? ""), enabled: Boolean(project) }).data;
  const named = project ? projects.find((p) => p.slug === project) : undefined;
  const editable = project ? can.project(project, "values.edit") : can.org("values.edit");
  const [adding, setAdding] = useCreateDialog();
  const environment = environments?.find((e) => e.name === search.environment);
  const shown = values.filter((v) => !environment || v.environmentId === environment.id).sort(byName);
  // A check reads its environment's value first, then the project's, then the organization's.
  const overridden = new Set([...variables, ...secrets].filter((v: Value) => !v.environmentId).map((v) => v.name));
  const noun = NOUN[kind];
  const add = editable && (
    <Button size="sm" onClick={() => setAdding(true)}>
      <Plus /> Add {noun.one}
    </Button>
  );
  const sharedPage = (
    <Link
      to={kind === "secret" ? "/$org/variables/secrets" : "/$org/variables"}
      params={{ org }}
      className="text-link hover:underline"
    >
      {organization.name}'s Variables
    </Link>
  );
  return (
    <>
      <PanelToolbar
        description={
          project ? (
            kind === "secret" ? (
              <>
                Tokens, passwords and keys {named?.name ?? "the project"}'s checks read {reads}. A runner receives only
                the secrets its check mentions, and scrubs them from every result.
              </>
            ) : (
              <>
                Values {named?.name ?? "the project"}'s checks read {reads}. A check reads each name from its
                environment first, then the project, then {organization.name}.
              </>
            )
          ) : kind === "secret" ? (
            <>
              Tokens, passwords and keys every project's checks read {reads}, unless a project sets the same name. A
              runner receives only the secrets its check mentions, and scrubs them from every result.
            </>
          ) : (
            <>
              Values every project's checks read {reads}, unless a project or environment sets the same name. Shown in
              clear and never redacted, so keep credentials in secrets.
            </>
          )
        }
      >
        {environments && environments.length > 0 && (
          <FacetFilter
            title="Environment"
            multiple={false}
            options={environments.map((e) => ({ value: e.name, label: e.name }))}
            value={search.environment ? [search.environment] : []}
            onChange={(next) => onSearch({ environment: next[0] })}
          />
        )}
        {values.length > 0 && add}
      </PanelToolbar>
      <ValuesTable
        org={org}
        kind={kind}
        project={project}
        label={project ? `${named?.name ?? "The project"}'s ${noun.many}` : `${noun.title}s`}
        rows={shown}
        environments={project ? (environments ?? []) : undefined}
        editable={editable}
        empty={
          search.environment ? (
            <EmptyState
              title={`No ${noun.many} of ${search.environment}'s own.`}
              description="Its checks read the project's."
              action={
                <Button variant="outline" size="sm" onClick={() => onSearch({ environment: undefined })}>
                  Clear filters
                </Button>
              }
            />
          ) : (
            <EmptyState
              icon={kind === "secret" ? KeyRound : Braces}
              title={project ? `No ${noun.many} of its own` : `No ${noun.many} yet`}
              description={
                kind === "secret"
                  ? project
                    ? `A secret keeps a token or password out of the project's check definitions; until it has one, its checks read ${organization.name}'s.`
                    : "A secret keeps a token or password out of every check definition, and out of every result."
                  : project
                    ? `A variable gives the project's checks a value such as a base URL; until it has one, they read ${organization.name}'s.`
                    : "A variable shares a value such as a base URL or a test account's name across every project's checks."
              }
              action={add}
            />
          )
        }
      />
      {project && (
        <Section
          id="shared"
          title={`From ${organization.name}`}
          description={
            <>
              Every project's checks read these; where this project sets the same name, its checks read the project's.
              Read-only here. Change them in {sharedPage}.
            </>
          }
        >
          <ValuesTable
            org={org}
            kind={kind}
            project={null}
            label={`${noun.title}s shared by ${organization.name}`}
            rows={shared ? [...shared].sort(byName) : undefined}
            editable={false}
            overridden={overridden}
            empty={<EmptyState variant="inline" title={`The organization shares no ${noun.many}.`} />}
          />
        </Section>
      )}
      {editable && (
        <AddValueDialog
          key={search.environment ?? "every"}
          org={org}
          kind={kind}
          project={project}
          environments={environments ?? []}
          environment={search.environment}
          open={adding}
          onOpenChange={setAdding}
        />
      )}
    </>
  );
}

function EnvironmentDialog({
  org,
  project,
  environment,
  open,
  onOpenChange,
}: {
  org: string;
  project: string;
  /** The environment being renamed; absent when adding one. */
  environment?: Schemas["Environment"];
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [name, setName] = useState(environment?.name ?? "");
  const save = useAction(
    () =>
      environment
        ? unwrap(
            api.PATCH("/api/v1/orgs/{org}/projects/{project}/environments/{id}", {
              params: { path: { org, project, id: environment.id } },
              body: { name },
            }),
          )
        : unwrap(
            api.POST("/api/v1/orgs/{org}/projects/{project}/environments", {
              params: { path: { org, project } },
              body: { name },
            }),
          ),
    {
      success: (saved) => (environment ? `Renamed to ${saved.name}` : `Environment ${saved.name} added`),
      invalidates: [[...keys.org(org), "environments"]],
      inline: true,
    },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setName(environment?.name ?? "");
      }}
      size="sm"
      title={environment ? `Rename ${environment.name}` : "Add an environment"}
      description={
        environment
          ? "Checks keep running in it; deploys must use the new name from now on."
          : "Staging and production, say: one script monitors both, as one check in each, each with its own values."
      }
      submitLabel={environment ? "Rename environment" : "Add environment"}
      errorTitle={environment ? "Environment not renamed" : "Environment not added"}
      submitDisabled={!name.trim() || name === environment?.name}
      onSubmit={() => save.mutateAsync(undefined)}
    >
      <Field>
        <FieldLabel htmlFor="environment-name">Name</FieldLabel>
        <DialogField
          name="name"
          description={
            <>
              What <code className="font-mono">ferricheck deploy --environment</code> and the check form call it.
            </>
          }
        >
          {(error) => (
            <Input
              id="environment-name"
              placeholder="staging"
              value={name}
              onChange={(e) => setName(environmentName(e.target.value))}
              className="font-mono"
              autoComplete="off"
              spellCheck={false}
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
    </FormDialog>
  );
}

/**
 * The Environments tab: a project's, or at organization level every
 * reached project's with a Project column and facet. Each links to its own
 * values in the Variables tab.
 */
export function EnvironmentsPanel({
  org,
  project,
  search,
  onSearch,
}: {
  org: string;
  project: string | null;
  search: ProjectListSearch;
  onSearch: (patch: Partial<ProjectListSearch>) => void;
}) {
  const can = useRights(org);
  const navigate = useNavigate();
  const names = useProjectNames(org);
  const facet = facetOf(project, search.project);
  const own = useQuery({ ...environmentsQuery(org, project ?? ""), enabled: Boolean(project) });
  const across = useInfiniteQuery({ ...orgEnvironmentsQuery(org, facet), enabled: !project });
  const rows = project ? own.data : across.data?.pages.flatMap((page) => page.items);
  const list = project ? own : across;
  const [adding, setAdding] = useCreateDialog();
  const [renaming, setRenaming] = useState<{ open: boolean; item?: Schemas["Environment"] }>({ open: false });
  const remove = useAction(
    (environment: Schemas["Environment"]) =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{project}/environments/{id}", {
          params: { path: { org, project: environment.projectSlug, id: environment.id } },
        }),
      ),
    {
      success: (_, environment) => `Environment ${environment.name} deleted`,
      invalidates: invalidatesValues(org),
      inline: true,
    },
  );
  const editable = (environment: Schemas["Environment"]) => can.project(environment.projectSlug, "values.edit");
  const add = (
    <NewInProject
      org={org}
      project={project}
      action="values.edit"
      label="Add environment"
      icon={<Plus />}
      size="sm"
      open={(chosen) =>
        chosen === project
          ? setAdding(true)
          : void navigate({
              to: "/$org/$project/variables/environments",
              params: { org, project: chosen },
              search: { create: true },
            })
      }
    />
  );
  const columns: Column<Schemas["Environment"]>[] = [
    {
      id: "name",
      header: "Environment",
      width: "w-56 max-w-56",
      cell: (environment) => <Truncate className="font-mono font-medium">{environment.name}</Truncate>,
    },
    ...(project ? [] : [projectColumn<Schemas["Environment"]>(org, names, (environment) => environment.projectSlug)]),
    {
      id: "values",
      header: "Values",
      grow: true,
      cell: (environment) => (
        <Link
          to="/$org/$project/variables"
          params={{ org, project: environment.projectSlug }}
          search={{ environment: environment.name }}
          className={`truncate text-link hover:underline ${aboveRowLink}`}
        >
          {environment.variables + environment.secrets === 0
            ? "None of its own"
            : `${plural(environment.variables, "variable")}, ${plural(environment.secrets, "secret")}`}
        </Link>
      ),
    },
    {
      id: "checks",
      header: "Checks",
      align: "end",
      width: "w-24",
      cell: (environment) => <span className="tabular-nums">{count(environment.checks)}</span>,
    },
    {
      id: "created",
      header: "Added",
      align: "end",
      hideBelow: "md",
      cell: (environment) => <Timestamp iso={environment.createdAt} className="text-muted-foreground" />,
    },
    ...((rows ?? []).some(editable)
      ? [
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: "w-20",
            cell: (environment: Schemas["Environment"]) =>
              editable(environment) && (
                <div className="flex justify-end gap-1">
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={`Rename ${environment.name}`}
                    onClick={() => setRenaming({ open: true, item: environment })}
                  >
                    <Pencil />
                  </Button>
                  <ConfirmDialog
                    title={`Delete ${environment.name}?`}
                    description="Its variables and secrets are deleted with it. An environment checks still run in cannot be deleted; move them first."
                    action="Delete environment"
                    onConfirm={() => remove.mutateAsync(environment)}
                  >
                    <Button variant="ghost" size="icon-sm" aria-label={`Delete ${environment.name}`}>
                      <Trash2 />
                    </Button>
                  </ConfirmDialog>
                </div>
              ),
          },
        ]
      : []),
  ];
  return (
    <>
      <PanelToolbar
        description={
          project
            ? "Staging and production, say: one script monitors both, as one check in each. An environment's values override the project's for the checks that run in it."
            : "Each project's environments, such as staging and production. An environment's values override its project's for the checks that run in it."
        }
      >
        {!project && <ProjectFilter org={org} value={facet} onChange={(value) => onSearch({ project: value })} />}
        {(rows?.length ?? 0) > 0 && add}
      </PanelToolbar>
      <DataTable
        label="Environments"
        rows={rows}
        loading={list.isPending}
        error={list.error}
        onRetry={() => void list.refetch()}
        rowKey={(environment) => environment.id}
        columns={columns}
        footer={
          !project &&
          rows && (
            <LoadMore
              shown={rows.length}
              hasMore={!!across.hasNextPage}
              loading={across.isFetchingNextPage}
              onLoad={() => void across.fetchNextPage()}
            />
          )
        }
        empty={
          facet.length > 0 ? (
            <EmptyState
              title="No environments in these projects."
              action={
                <Button variant="outline" size="sm" onClick={() => onSearch({ project: undefined })}>
                  Clear filters
                </Button>
              }
            />
          ) : (
            <EmptyState
              icon={Layers}
              title="No environments yet"
              description="An environment lets one script monitor staging and production as two checks, each with its own base URL, accounts or keys."
              action={add}
            />
          )
        }
      />
      {project && can.project(project, "values.edit") && (
        <EnvironmentDialog org={org} project={project} open={adding} onOpenChange={setAdding} />
      )}
      {renaming.item && (
        <EnvironmentDialog
          key={renaming.item.id}
          org={org}
          project={renaming.item.projectSlug}
          environment={renaming.item}
          open={renaming.open}
          onOpenChange={(open) => setRenaming((current) => ({ ...current, open }))}
        />
      )}
    </>
  );
}

type BrowserFile = Schemas["BrowserFile"];
type FileKind = Schemas["BrowserFileKind"];

const FILE_KINDS: Record<FileKind, { label: string; placeholder: string; hint: string }> = {
  storage_state: {
    label: "Storage state",
    placeholder: '{ "cookies": [ ... ], "origins": [ ... ] }',
    hint: "What context.storageState() writes after a sign-in: cookies and each origin's local storage. A check that names it starts signed in.",
  },
  har: {
    label: "HAR archive",
    placeholder: '{ "log": { "entries": [ ... ] } }',
    hint: "A HAR 1.2 archive, as a browser's network panel or a check's own HAR evidence saves it. A check that names it answers requests from it.",
  },
};

/** What a file says about itself, in a few words. */
function holds(file: BrowserFile): string {
  const { cookies = 0, origins = 0, entries = 0, hosts = [] } = file.summary;
  const what =
    file.kind === "har"
      ? `${count(entries)} ${entries === 1 ? "response" : "responses"}`
      : `${count(cookies)} ${cookies === 1 ? "cookie" : "cookies"}, ${count(origins)} ${origins === 1 ? "origin" : "origins"}`;
  return hosts.length > 0 ? `${what} for ${hosts.slice(0, 3).join(", ")}${hosts.length > 3 ? " and more" : ""}` : what;
}

/** Pasted JSON, or the text of a file chosen from disk. */
function JsonInput({
  id,
  value,
  onChange,
  placeholder,
  label,
}: {
  id: string;
  value: string;
  onChange: (text: string) => void;
  placeholder: string;
  label: string;
}) {
  const picker = useRef<HTMLInputElement>(null);
  const [chosen, setChosen] = useState<string>();
  return (
    <div className="flex flex-col gap-2">
      <DialogField name="content">
        {(error) => (
          <Textarea
            id={id}
            rows={6}
            spellCheck={false}
            placeholder={placeholder}
            className="max-h-64 font-mono type-meta"
            value={value}
            onChange={(event) => {
              setChosen(undefined);
              onChange(event.target.value);
            }}
            aria-invalid={Boolean(error) || undefined}
          />
        )}
      </DialogField>
      <div className="flex items-center gap-3">
        <input
          ref={picker}
          type="file"
          accept=".json,.har,application/json"
          className="sr-only"
          tabIndex={-1}
          aria-label={label}
          onChange={async (event) => {
            const file = event.target.files?.[0];
            if (!file) return;
            onChange(await file.text());
            setChosen(`${file.name}, ${size(file.size)}`);
            event.target.value = "";
          }}
        />
        <Button type="button" variant="outline" size="sm" onClick={() => picker.current?.click()}>
          <Upload /> Choose a file
        </Button>
        <span className="type-meta text-faint">{chosen ?? "Or paste the JSON above."}</span>
      </div>
    </div>
  );
}

/** Uploads a file to a project, or replaces one's content. */
function FileDialog({
  org,
  project,
  file,
  open,
  onOpenChange,
}: {
  org: string;
  project: string;
  /** The file being replaced; absent when uploading a new one. */
  file?: BrowserFile;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [kind, setKind] = useState<FileKind>("storage_state");
  const [name, setName] = useState("");
  const [content, setContent] = useState("");
  const save = useAction(
    () =>
      file
        ? unwrap(
            api.PUT("/api/v1/orgs/{org}/projects/{project}/browser-files/{id}", {
              params: { path: { org, project, id: file.id } },
              body: { content },
            }),
          )
        : unwrap(
            api.POST("/api/v1/orgs/{org}/projects/{project}/browser-files", {
              params: { path: { org, project } },
              body: { kind, name: name.trim(), content },
            }),
          ),
    {
      success: (saved) => (file ? `${saved.name} replaced` : `${saved.name} uploaded`),
      invalidates: [[...keys.org(org), "browser-files"]],
      inline: true,
    },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setName("");
          setContent("");
        }
      }}
      size="lg"
      title={file ? `Replace ${file.name}` : "Upload a browser file"}
      description={
        file
          ? "Checks that use it read the new content from their next run. The old content is not kept."
          : "The project's browser checks name it under Starting state. It is encrypted at rest and never shown again."
      }
      submitLabel={file ? "Replace file" : "Upload file"}
      errorTitle={file ? "File not replaced" : "File not uploaded"}
      submitDisabled={(!file && !name.trim()) || !content.trim()}
      onSubmit={() => save.mutateAsync(undefined)}
    >
      {!file && (
        <>
          <Field>
            <FieldLabel>Kind</FieldLabel>
            <SegmentedControl
              label="Kind"
              size="sm"
              value={kind}
              onChange={setKind}
              items={[
                { value: "storage_state", label: FILE_KINDS.storage_state.label },
                { value: "har", label: FILE_KINDS.har.label },
              ]}
            />
            <FieldDescription>{FILE_KINDS[kind].hint}</FieldDescription>
          </Field>
          <Field>
            <FieldLabel htmlFor="file-name">Name</FieldLabel>
            <DialogField name="name" description="Letters, digits, dots, dashes and underscores.">
              {(error) => (
                <Input
                  id="file-name"
                  placeholder={kind === "har" ? "checkout.har" : "signed-in"}
                  value={name}
                  onChange={(e) => setName(e.target.value.replace(/[^A-Za-z0-9._-]/g, "-"))}
                  className="font-mono sm:w-64"
                  autoComplete="off"
                  aria-invalid={Boolean(error) || undefined}
                />
              )}
            </DialogField>
          </Field>
        </>
      )}
      <Field>
        <FieldLabel htmlFor="file-content">{file ? "New content" : "Content"}</FieldLabel>
        <JsonInput
          id="file-content"
          label={file ? "Replacement file to upload" : "File to upload"}
          value={content}
          onChange={setContent}
          placeholder={FILE_KINDS[file?.kind ?? kind].placeholder}
        />
      </Field>
    </FormDialog>
  );
}

/**
 * The Files tab: the storage states and HAR archives browser checks start
 * from, a project's or every reached project's with a Project column and
 * facet.
 */
export function FilesPanel({
  org,
  project,
  search,
  onSearch,
}: {
  org: string;
  project: string | null;
  search: ProjectListSearch;
  onSearch: (patch: Partial<ProjectListSearch>) => void;
}) {
  const can = useRights(org);
  const navigate = useNavigate();
  const names = useProjectNames(org);
  const facet = facetOf(project, search.project);
  const own = useQuery({ ...browserFilesQuery(org, project ?? ""), enabled: Boolean(project) });
  const across = useInfiniteQuery({ ...orgBrowserFilesQuery(org, facet), enabled: !project });
  const rows = project ? own.data : across.data?.pages.flatMap((page) => page.items);
  const list = project ? own : across;
  const [adding, setAdding] = useCreateDialog();
  const [replacing, setReplacing] = useState<{ open: boolean; item?: BrowserFile }>({ open: false });
  const remove = useAction(
    (file: BrowserFile) =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{project}/browser-files/{id}", {
          params: { path: { org, project: file.projectSlug, id: file.id } },
        }),
      ),
    { success: (_, file) => `${file.name} deleted`, invalidates: [[...keys.org(org), "browser-files"]], inline: true },
  );
  const editable = (file: BrowserFile) => can.project(file.projectSlug, "values.edit");
  const add = (
    <NewInProject
      org={org}
      project={project}
      action="values.edit"
      label="Upload file"
      icon={<Upload />}
      size="sm"
      open={(chosen) =>
        chosen === project
          ? setAdding(true)
          : void navigate({
              to: "/$org/$project/variables/files",
              params: { org, project: chosen },
              search: { create: true },
            })
      }
    />
  );
  const columns: Column<BrowserFile>[] = [
    {
      id: "name",
      header: "Name",
      width: "w-56 max-w-56",
      cell: (file) => <Truncate className="font-mono type-meta font-medium">{file.name}</Truncate>,
    },
    ...(project ? [] : [projectColumn<BrowserFile>(org, names, (file) => file.projectSlug)]),
    {
      id: "kind",
      header: "Kind",
      hideBelow: "xl",
      width: "w-36",
      cell: (file) => <span className="text-muted-foreground">{FILE_KINDS[file.kind].label}</span>,
    },
    {
      id: "holds",
      header: "Holds",
      grow: true,
      hideBelow: "sm",
      cell: (file) => <Truncate className="text-muted-foreground">{holds(file)}</Truncate>,
    },
    {
      id: "used",
      header: "Used by",
      width: "w-48 max-w-48",
      cell: (file) =>
        file.usedBy.length === 0 ? (
          <span className="text-faint">No check uses it</span>
        ) : (
          <span className="flex min-w-0 items-center gap-1.5">
            <Link
              to="/$org/$project/checks/$checkId"
              params={{ org, project: file.projectSlug, checkId: file.usedBy[0]!.id }}
              className="min-w-0 truncate text-link hover:underline"
            >
              {file.usedBy[0]!.name}
            </Link>
            {file.usedBy.length > 1 && (
              <Tooltip>
                <TooltipTrigger asChild>
                  <span className="shrink-0 text-muted-foreground tabular-nums" tabIndex={0}>
                    +{file.usedBy.length - 1}
                  </span>
                </TooltipTrigger>
                <TooltipContent>{file.usedBy.map((check) => check.name).join(", ")}</TooltipContent>
              </Tooltip>
            )}
          </span>
        ),
    },
    {
      id: "size",
      header: "Size",
      align: "end",
      hideBelow: "xl",
      cell: (file) => <span className="text-muted-foreground tabular-nums">{size(file.size)}</span>,
    },
    {
      id: "updated",
      header: "Updated",
      align: "end",
      hideBelow: "md",
      cell: (file) => <Timestamp iso={file.updatedAt} className="text-muted-foreground" />,
    },
    ...((rows ?? []).some(editable)
      ? [
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: "w-20",
            cell: (file: BrowserFile) =>
              editable(file) && (
                <div className="flex justify-end gap-1">
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={`Replace ${file.name}`}
                    onClick={() => setReplacing({ open: true, item: file })}
                  >
                    <Pencil />
                  </Button>
                  <ConfirmDialog
                    title={`Delete ${file.name}?`}
                    description={
                      file.usedBy.length > 0
                        ? `${file.usedBy.map((c) => c.name).join(", ")} still ${file.usedBy.length === 1 ? "uses" : "use"} it, so it cannot be deleted until they point elsewhere.`
                        : "Its content is gone for good; upload it again to use it. This cannot be undone."
                    }
                    action="Delete file"
                    onConfirm={() => remove.mutateAsync(file)}
                  >
                    <Button variant="ghost" size="icon-sm" aria-label={`Delete ${file.name}`}>
                      <Trash2 />
                    </Button>
                  </ConfirmDialog>
                </div>
              ),
          },
        ]
      : []),
  ];
  return (
    <>
      <PanelToolbar
        description={
          project
            ? "Files the project's browser checks start from: a storage state, so a page starts signed in, and HAR archives to answer requests from. They reach a runner only inside the job of a check that names them."
            : "Files each project's browser checks start from: storage states, so a page starts signed in, and HAR archives to answer requests from."
        }
      >
        {!project && <ProjectFilter org={org} value={facet} onChange={(value) => onSearch({ project: value })} />}
        {(rows?.length ?? 0) > 0 && add}
      </PanelToolbar>
      <DataTable
        label="Browser files"
        rows={rows}
        loading={list.isPending}
        error={list.error}
        onRetry={() => void list.refetch()}
        rowKey={(file) => file.id}
        columns={columns}
        footer={
          !project &&
          rows && (
            <LoadMore
              shown={rows.length}
              hasMore={!!across.hasNextPage}
              loading={across.isFetchingNextPage}
              onLoad={() => void across.fetchNextPage()}
            />
          )
        }
        empty={
          facet.length > 0 ? (
            <EmptyState
              title="No files in these projects."
              action={
                <Button variant="outline" size="sm" onClick={() => onSearch({ project: undefined })}>
                  Clear filters
                </Button>
              }
            />
          ) : (
            <EmptyState
              icon={FileJson}
              title="No browser files yet"
              description="A storage state lets a browser check start signed in, and a HAR archive answers its requests without the real server."
              action={add}
            />
          )
        }
      />
      {project && can.project(project, "values.edit") && (
        <FileDialog org={org} project={project} open={adding} onOpenChange={setAdding} />
      )}
      {replacing.item && (
        <FileDialog
          key={replacing.item.id}
          org={org}
          project={replacing.item.projectSlug}
          file={replacing.item}
          open={replacing.open}
          onOpenChange={(open) => setReplacing((current) => ({ ...current, open }))}
        />
      )}
    </>
  );
}
