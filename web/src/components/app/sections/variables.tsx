import { Link, useNavigate } from "@tanstack/react-router";
import { useInfiniteQuery, useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useRef, useState } from "react";
import { Braces, FileJson, Layers, Lock, Pencil, Plus, Trash2, Upload } from "lucide-react";
import { z } from "zod";
import { cn } from "cn";
import { api, sentence, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import {
  browserFilesQuery,
  environmentsQuery,
  keys,
  orgBrowserFilesQuery,
  orgEnvironmentsQuery,
  orgQuery,
  orgVariablesQuery,
  projectVariablesQuery,
  variableImpactQuery,
  variableQuery,
} from "#/api/queries";
import { DataTable, LoadMore, SelectionBar, Truncate, aboveRowLink, rowLink } from "#/components/app/data-table";
import { useEachAction } from "#/components/app/bulk";
import type { Column } from "#/components/app/data-table";
import { PanelToolbar } from "#/components/app/detail-tabs";
import { DetailSheet, SheetField, SheetFields } from "#/components/app/detail-sheet";
import { ConfirmDialog, DialogField, FormDialog, Modal } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { FacetFilter } from "#/components/app/filter-bar";
import { plural } from "#/components/app/locations";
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
import { secretStoresQuery } from "#/components/app/secret-stores";
import { SearchField, SegmentedControl } from "#/components/app/toolbar";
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

type Variable = Schemas["Variable"];
type Kind = Schemas["VariableKind"];

const KIND: Record<Kind, { label: string; noun: string }> = {
  plain: { label: "Variable", noun: "variable" },
  secret: { label: "Secret", noun: "secret" },
};

/** Every environment of a project at once, as a value's scope. */
const EVERY = "";
/** The organization's own, as the scope the Add dialog offers at organization level. */
const ORGANIZATION = "";

/** `UPPER_SNAKE_CASE` as it is typed, which variable names must be. */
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

export const variablesSearch = z.object({
  create: z.boolean().optional(),
  kind: z.enum(["plain", "secret"]).optional(),
  environment: z.string().optional(),
  project: projectFacet,
  q: z.string().optional(),
  /** The variable whose sheet is open. */
  value: z.string().optional(),
});
export type VariablesSearch = z.infer<typeof variablesSearch>;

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

function KindField({ id, value, onChange }: { id: string; value: Kind; onChange: (kind: Kind) => void }) {
  return (
    <Field>
      <FieldLabel id={id}>Kind</FieldLabel>
      <SegmentedControl
        label="Kind"
        size="sm"
        value={value}
        onChange={onChange}
        items={[
          { value: "plain", label: "Variable" },
          { value: "secret", label: "Secret" },
        ]}
      />
      <FieldDescription>
        {value === "secret"
          ? "Encrypted at rest, never shown again, and scrubbed from every result."
          : "Shown in clear and never redacted, so keep credentials in secrets."}
      </FieldDescription>
    </Field>
  );
}

const invalidatesValues = (org: string) => [
  [...keys.org(org), "variables"],
  [...keys.org(org), "environments"],
];

/**
 * Adds a variable: inside a project, the project's for every environment or
 * one; at organization level, the organization's own or one project's.
 */
function AddVariableDialog({
  org,
  project,
  kind: presetKind,
  environment,
  open,
  onOpenChange,
}: {
  org: string;
  project: string | null;
  kind?: Kind;
  /** The environment chosen when it opens, by name. */
  environment?: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const can = useRights(org);
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const owners = project ? [] : can.projectsWhere("values.edit");
  const ownOrg = !project && can.org("values.edit");
  const [owner, setOwner] = useState<string>(project ?? (ownOrg ? ORGANIZATION : (owners[0]?.slug ?? ORGANIZATION)));
  const environments = useQuery({ ...environmentsQuery(org, owner), enabled: owner !== ORGANIZATION }).data ?? [];
  const [name, setName] = useState("");
  const [value, setValue] = useState("");
  const [kind, setKind] = useState<Kind>(presetKind ?? "plain");
  const [multiline, setMultiline] = useState(false);
  const [store, setStore] = useState("");
  const [reference, setReference] = useState("");
  const fromStore = kind === "secret" && store !== "";
  const preset = environments.find((e) => e.name === environment)?.id ?? EVERY;
  const [scope, setScope] = useState<string>();
  const chosen = scope ?? preset;
  const reset = () => {
    setName("");
    setValue("");
    setKind(presetKind ?? "plain");
    setMultiline(false);
    setScope(undefined);
    setStore("");
    setReference("");
  };
  const create = useAction(
    () => {
      const body = fromStore ? { name, kind, store, reference } : { name, value, kind };
      if (owner === ORGANIZATION)
        return unwrap(api.POST("/api/v1/orgs/{org}/variables", { params: { path: { org } }, body }));
      return unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/variables", {
          params: { path: { org, project: owner } },
          body: { ...body, environmentId: chosen || null },
        }),
      );
    },
    { success: `${KIND[kind].label} ${name} added`, invalidates: invalidatesValues(org), inline: true },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) reset();
      }}
      title={kind === "secret" ? "Add a secret" : "Add a variable"}
      description={`Checks read it ${project ? "" : "anywhere it applies "}by name, as {{NAME}} or process.env.NAME.`}
      submitLabel={kind === "secret" ? "Add secret" : "Add variable"}
      errorTitle={kind === "secret" ? "Secret not added" : "Variable not added"}
      submitDisabled={!name.trim() || (fromStore ? !reference.trim() : !value)}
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
      <KindField id="value-kind" value={kind} onChange={setKind} />
      <KeptIn
        id="value"
        org={org}
        enabled={open && kind === "secret"}
        store={kind === "secret" ? store : ""}
        reference={reference}
        onStoreChange={setStore}
        onReferenceChange={setReference}
      />
      {!fromStore && (
        <>
          <Field>
            <FieldLabel htmlFor="value-value">Value</FieldLabel>
            <ValueInput id="value-value" kind={kind} value={value} onChange={setValue} multiline={multiline} />
          </Field>
          {kind === "secret" && <Multiline id="value-multiline" checked={multiline} onChange={setMultiline} />}
        </>
      )}
      {!project && (ownOrg || owners.length > 0) && (
        <Field>
          <FieldLabel htmlFor="value-owner">Read by</FieldLabel>
          <Select
            value={owner || "organization"}
            onValueChange={(next) => {
              setOwner(next === "organization" ? ORGANIZATION : next);
              setScope(undefined);
            }}
          >
            <SelectTrigger id="value-owner" className="sm:w-64">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {ownOrg && <SelectItem value="organization">Every project in {organization.name}</SelectItem>}
              {owners.map((p) => (
                <SelectItem key={p.id} value={p.slug}>
                  {p.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <FieldDescription>A project's value overrides the organization's for its checks.</FieldDescription>
        </Field>
      )}
      {owner !== ORGANIZATION && environments.length > 0 && (
        <Field>
          <FieldLabel htmlFor="value-environment">Environment</FieldLabel>
          <Select value={chosen || "every"} onValueChange={(next) => setScope(next === "every" ? EVERY : next)}>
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

function KeptIn({
  id,
  org,
  enabled,
  store,
  reference,
  onStoreChange,
  onReferenceChange,
}: {
  id: string;
  org: string;
  enabled: boolean;
  store: string;
  reference: string;
  onStoreChange: (store: string) => void;
  onReferenceChange: (reference: string) => void;
}) {
  const stores = useQuery({ ...secretStoresQuery(org), enabled }).data ?? [];
  return (
    <>
      {enabled && (stores.length > 0 || store !== "") && (
        <Field>
          <FieldLabel htmlFor={`${id}-store`}>Kept in</FieldLabel>
          <Select value={store || "here"} onValueChange={(next) => onStoreChange(next === "here" ? "" : next)}>
            <SelectTrigger id={`${id}-store`} className="sm:w-64">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              <SelectItem value="here">ferricheck, encrypted</SelectItem>
              {stores.map((s) => (
                <SelectItem key={s.id} value={s.name}>
                  <span className="font-mono">{s.name}</span>
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <FieldDescription>A store's value is read when a run needs it and never kept here.</FieldDescription>
        </Field>
      )}
      {store !== "" && (
        <Field>
          <FieldLabel htmlFor={`${id}-reference`}>Reference</FieldLabel>
          <DialogField name="reference" description="Where in the store, a field after #: web/stripe#api_key.">
            {(error) => (
              <Input
                id={`${id}-reference`}
                value={reference}
                onChange={(e) => onReferenceChange(e.target.value)}
                className="font-mono"
                autoComplete="off"
                spellCheck={false}
                aria-invalid={Boolean(error) || undefined}
              />
            )}
          </DialogField>
        </Field>
      )}
    </>
  );
}

/** Gives a variable a new value, and kind: a new version. A secret's value is never shown, so it is typed again. */
function EditVariableDialog({
  org,
  row,
  onOpenChange,
}: {
  org: string;
  row: Variable | undefined;
  onOpenChange: (open: boolean) => void;
}) {
  const [draft, setDraft] = useState(row?.value ?? "");
  const [kind, setKind] = useState<Kind>(row?.kind ?? "plain");
  const [multiline, setMultiline] = useState(false);
  const [store, setStore] = useState(row?.store ?? "");
  const [reference, setReference] = useState(row?.reference ?? "");
  const fromStore = kind === "secret" && store !== "";
  const update = useAction(
    () => {
      const id = row?.id ?? "";
      const body = fromStore ? { kind, store, reference } : { value: draft, kind };
      return row?.projectSlug
        ? unwrap(
            api.PATCH("/api/v1/orgs/{org}/projects/{project}/variables/{id}", {
              params: { path: { org, project: row.projectSlug, id } },
              body,
            }),
          )
        : unwrap(api.PATCH("/api/v1/orgs/{org}/variables/{id}", { params: { path: { org, id } }, body }));
    },
    {
      success: (saved) => `${saved.name} is now version ${saved.version}`,
      invalidates: invalidatesValues(org),
      inline: true,
    },
  );
  const secret = row?.kind === "secret";
  return (
    <FormDialog
      open={row !== undefined}
      onOpenChange={onOpenChange}
      title={secret && !fromStore ? `Replace ${row?.name}` : `Edit ${row?.name}`}
      description={
        <>
          The next run of every check that reads it gets the new value, as version {(row?.version ?? 0) + 1}.
          {secret && " The old value is never shown; it can be restored for 30 days."}
        </>
      }
      submitLabel={fromStore ? "Save secret" : secret ? "Replace value" : "Save variable"}
      errorTitle={fromStore ? "Secret not saved" : secret ? "Secret not replaced" : "Variable not saved"}
      submitDisabled={
        fromStore
          ? !reference.trim() || (store === row?.store && reference === row?.reference)
          : !draft || (draft === row?.value && kind === row?.kind)
      }
      onSubmit={() => update.mutateAsync(undefined)}
    >
      <KindField id="value-draft-kind" value={kind} onChange={setKind} />
      <KeptIn
        id="value-draft"
        org={org}
        enabled={row !== undefined && kind === "secret"}
        store={kind === "secret" ? store : ""}
        reference={reference}
        onStoreChange={setStore}
        onReferenceChange={setReference}
      />
      {!fromStore && (
        <>
          <Field>
            <FieldLabel htmlFor="value-draft">{secret ? "New value" : "Value"}</FieldLabel>
            <ValueInput id="value-draft" kind={kind} value={draft} onChange={setDraft} multiline={multiline} />
          </Field>
          {kind === "secret" && <Multiline id="value-draft-multiline" checked={multiline} onChange={setMultiline} />}
        </>
      )}
    </FormDialog>
  );
}

/** How a variable's scope reads in a project's table, or across the organization. */
function scopeOf(row: Variable, organization: string) {
  if (row.level === "environment") return <span className="font-mono type-meta">{row.environment}</span>;
  if (row.level === "project") return "Every environment";
  return <span className="text-muted-foreground">{organization}, every project</span>;
}

/** Hidden by production, Hidden by Web: what a check reads instead of this row. */
function hiddenLabel(row: Variable, projectName: string | undefined) {
  if (!row.hiddenBy) return undefined;
  return row.hiddenBy.level === "environment"
    ? `Hidden by ${row.hiddenBy.environment}`
    : `Hidden by ${projectName ?? "the project"}`;
}

function ValueCell({ row }: { row: Variable }) {
  if (row.store)
    return (
      <span className="inline-flex min-w-0 items-center gap-1.5 text-muted-foreground">
        <Lock className="size-3.5 shrink-0" aria-hidden />
        <span className="truncate">
          From {row.store}, <span className="font-mono type-meta">{row.reference}</span>
        </span>
      </span>
    );
  if (row.kind === "secret")
    return (
      <span className="inline-flex min-w-0 items-center gap-1.5 text-muted-foreground">
        <Lock className="size-3.5 shrink-0" aria-hidden />
        <span className="truncate">Secret, version {row.version}</span>
      </span>
    );
  return <Truncate className="font-mono type-meta">{row.value}</Truncate>;
}

/**
 * Deleting a variable: what its checks read without it, from the impact the
 * server computes; refused outright when they would read nothing.
 */
function DeleteVariable({
  org,
  row,
  onOpenChange,
  onDeleted,
}: {
  org: string;
  row: Variable | undefined;
  onOpenChange: (open: boolean) => void;
  onDeleted?: () => void;
}) {
  const impact = useQuery({
    ...variableImpactQuery(org, row?.projectSlug ?? null, row?.id ?? ""),
    enabled: row !== undefined,
  });
  const remove = useAction(
    (fallback: boolean) => {
      const id = row?.id ?? "";
      return row?.projectSlug
        ? unwrap(
            api.DELETE("/api/v1/orgs/{org}/projects/{project}/variables/{id}", {
              params: { path: { org, project: row.projectSlug, id }, query: { fallback } },
            }),
          )
        : unwrap(
            api.DELETE("/api/v1/orgs/{org}/variables/{id}", { params: { path: { org, id }, query: { fallback } } }),
          );
    },
    { success: `${row?.name} deleted`, invalidates: invalidatesValues(org), inline: true, onSuccess: onDeleted },
  );
  if (!row) return null;
  const found = impact.data;
  const checks = found?.checks ?? [];
  const list = checks.length > 0 && (
    <ul className="flex flex-col gap-1">
      {checks.map((check) => (
        <li key={check.id} className="truncate">
          <Link
            to="/$org/$project/checks/$checkId"
            params={{ org, project: check.projectSlug, checkId: check.id }}
            className="text-link hover:underline"
          >
            {check.name}
          </Link>
          {check.environment && <span className="text-muted-foreground"> in {check.environment}</span>}
        </li>
      ))}
    </ul>
  );
  if (found?.refused)
    return (
      <Modal
        open
        onOpenChange={onOpenChange}
        title={`${row.name} cannot be deleted`}
        description={sentence(found.refused)}
      >
        <div className="flex flex-col gap-3">
          {list}
          {found.locations.map((location) => (
            <p key={location.id}>
              <Link
                to="/$org/locations/$locationId/settings"
                params={{ org, locationId: location.id }}
                className="text-link hover:underline"
              >
                {location.name}
              </Link>{" "}
              names it in its TLS defaults.
            </p>
          ))}
        </div>
      </Modal>
    );
  const fallback = found?.fallback;
  const falls = fallback && checks.length + found.unreachedChecks > 0;
  const broader = fallback?.level === "project" ? "the project's value" : "the organization's value";
  return (
    <ConfirmDialog
      open
      onOpenChange={onOpenChange}
      title={`Delete ${row.name}${row.environment ? ` in ${row.environment}` : ""}?`}
      description={
        !found ? (
          "Checking what reads it…"
        ) : falls ? (
          <>
            {plural(checks.length + found.unreachedChecks, "check")}{" "}
            {checks.length + found.unreachedChecks === 1
              ? "reads it here; without it, it reads"
              : "read it here; without it, they read"}{" "}
            {broader}
            {fallback.kind === "plain" ? (
              <>
                , <span className="font-mono type-meta">{fallback.value}</span>
              </>
            ) : (
              ", a secret"
            )}
            . This cannot be undone.
          </>
        ) : (
          `No check reads it.${found.suiteRuns.length > 0 ? ` ${plural(found.suiteRuns.length, "suite run")} of the last 30 days asked for it.` : ""} This cannot be undone.`
        )
      }
      body={falls ? list : undefined}
      action={row.kind === "secret" ? "Delete secret" : "Delete variable"}
      onConfirm={() => (found ? remove.mutateAsync(Boolean(falls)) : undefined)}
    />
  );
}

/** One variable read in full: its value or version, scope, what reads it and its history. */
function VariableSheet({
  org,
  project,
  id,
  rows,
  onOpen,
  onEdit,
  onDelete,
}: {
  org: string;
  project: string | null;
  id: string | undefined;
  rows: Variable[];
  onOpen: (id: string | undefined) => void;
  onEdit: (row: Variable) => void;
  onDelete: (row: Variable) => void;
}) {
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const names = useProjectNames(org);
  const listed = rows.find((row) => row.id === id);
  // Inside a project its page reads every row its checks read; across the
  // organization each row is read where it belongs.
  const owner = project ?? listed?.projectSlug ?? null;
  const detail = useQuery({ ...variableQuery(org, owner, id ?? ""), enabled: Boolean(id) });
  const row = detail.data ?? listed;
  const index = rows.findIndex((r) => r.id === id);
  // The organization's own change at organization level, for every project.
  const inherited = Boolean(project && row?.level === "organization");
  const editable = row?.can.includes("edit") && !inherited;
  const restore = useAction(
    (version: number) => {
      const variable = row?.id ?? "";
      return row?.projectSlug
        ? unwrap(
            api.POST("/api/v1/orgs/{org}/projects/{project}/variables/{id}/versions/{version}/restore", {
              params: { path: { org, project: row.projectSlug, id: variable, version } },
            }),
          )
        : unwrap(
            api.POST("/api/v1/orgs/{org}/variables/{id}/versions/{version}/restore", {
              params: { path: { org, id: variable, version } },
            }),
          );
    },
    {
      success: (saved, version) => `${saved.name} is version ${version}'s value again, as version ${saved.version}`,
      invalidates: invalidatesValues(org),
    },
  );
  const where = row
    ? row.level === "organization"
      ? `${organization.name}, every project`
      : `${names.get(row.projectSlug ?? "") ?? row.projectSlug}${row.environment ? ` · ${row.environment}` : ""}`
    : "";
  return (
    <DetailSheet
      open={Boolean(id)}
      onOpenChange={(open) => !open && onOpen(undefined)}
      title={<span className="font-mono">{row?.name}</span>}
      description={row ? `${KIND[row.kind].label} · ${where}` : undefined}
      onPrevious={index > 0 ? () => onOpen(rows[index - 1]!.id) : undefined}
      onNext={index >= 0 && index < rows.length - 1 ? () => onOpen(rows[index + 1]!.id) : undefined}
      footer={
        row && inherited ? (
          <Link to="/$org/variables" params={{ org }} search={{ value: row.id }} className="text-link hover:underline">
            Change it in {organization.name}'s Variables
          </Link>
        ) : row && editable ? (
          <>
            <Button variant="outline" size="sm" onClick={() => onDelete(row)}>
              <Trash2 /> Delete
            </Button>
            <Button variant="outline" size="sm" onClick={() => onEdit(row)}>
              <Pencil /> {row.store ? "Edit reference" : row.kind === "secret" ? "Replace value" : "Edit value"}
            </Button>
          </>
        ) : undefined
      }
    >
      {row && (
        <SheetFields>
          <SheetField label="Value">
            {row.store ? (
              <span>
                Read from {row.store} when a run needs it:{" "}
                <span className="font-mono type-meta break-all">{row.reference}</span>, version {row.version}.
              </span>
            ) : row.kind === "secret" ? (
              <span className="inline-flex items-center gap-1.5">
                <Lock className="size-3.5" aria-hidden /> Secret, version {row.version}. Never shown.
              </span>
            ) : (
              <span className="font-mono type-meta break-all">{row.value}</span>
            )}
          </SheetField>
          <SheetField label="Read by">
            {row.level === "environment"
              ? `Checks in ${row.environment}, over the project's value.`
              : row.level === "project"
                ? "Every check in the project, unless its environment sets the name."
                : "Every project's checks, unless the project or environment sets the name."}
            {row.hiddenBy && (
              <span className="block text-muted-foreground">{hiddenLabel(row, names.get(project ?? ""))} here.</span>
            )}
          </SheetField>
          <SheetField label="Last used">
            {row.lastUsedAt ? (
              <Timestamp iso={row.lastUsedAt} />
            ) : (
              <span className="text-muted-foreground">Not yet</span>
            )}
          </SheetField>
          <SheetField label="Used by">
            {detail.data && detail.data.checks.length > 0 ? (
              <ul className="flex flex-col gap-1">
                {detail.data.checks.map((check) => (
                  <li key={check.id} className="truncate">
                    <Link
                      to="/$org/$project/checks/$checkId"
                      params={{ org, project: check.projectSlug, checkId: check.id }}
                      className="text-link hover:underline"
                    >
                      {check.name}
                    </Link>
                    {check.environment && <span className="text-muted-foreground"> in {check.environment}</span>}
                  </li>
                ))}
              </ul>
            ) : (
              <span className="text-muted-foreground">No check reads it.</span>
            )}
          </SheetField>
          {detail.data && detail.data.locations.length > 0 && (
            <SheetField label="Locations">
              {detail.data.locations.map((location) => (
                <Link
                  key={location.id}
                  to="/$org/locations/$locationId/settings"
                  params={{ org, locationId: location.id }}
                  className="block text-link hover:underline"
                >
                  {location.name}
                </Link>
              ))}
            </SheetField>
          )}
          {detail.data && detail.data.suiteRuns.length > 0 && (
            <SheetField label="Suite runs">
              {plural(detail.data.suiteRuns.length, "run")} of the last 30 days asked for it, the latest{" "}
              <Link
                to="/$org/$project/suites/$suiteId/runs/$runId"
                params={{
                  org,
                  project: detail.data.suiteRuns[0]!.projectSlug,
                  suiteId: detail.data.suiteRuns[0]!.suiteId,
                  runId: detail.data.suiteRuns[0]!.id,
                }}
                className="text-link hover:underline"
              >
                <Timestamp iso={detail.data.suiteRuns[0]!.createdAt} />
              </Link>
              .
            </SheetField>
          )}
          {detail.data && (
            <SheetField label="History">
              <ol className="flex flex-col gap-1.5">
                {detail.data.versions.map((version) => (
                  <li key={version.version} className="flex min-w-0 items-baseline gap-2">
                    <span className="w-8 shrink-0 tabular-nums text-muted-foreground">v{version.version}</span>
                    <span className="min-w-0 flex-1 truncate">
                      {version.kind === "plain" && <span className="font-mono type-meta">{version.value} </span>}
                      <span className="text-muted-foreground">by {version.setBy ?? "a deleted account"}</span>
                    </span>
                    <Timestamp iso={version.setAt} className="shrink-0 text-muted-foreground" />
                    {editable && version.restorable && (
                      <Button
                        variant="ghost"
                        size="sm"
                        className="-my-1 shrink-0"
                        aria-label={`Restore version ${version.version}`}
                        disabled={restore.isPending}
                        onClick={() => restore.mutate(version.version)}
                      >
                        Restore
                      </Button>
                    )}
                  </li>
                ))}
              </ol>
            </SheetField>
          )}
        </SheetFields>
      )}
    </DetailSheet>
  );
}

/**
 * The Variables tab, plain and secret in one table. Inside a project, every
 * value its checks read: its own, its environments' and the organization's,
 * a row a more specific one hides marked as such; with an Environment facet,
 * exactly what that environment's checks read. At organization level, the
 * organization's own and every reached project's, with Project and
 * Environment columns.
 */
export function VariablesPanel({
  org,
  project,
  search,
  onSearch,
}: {
  org: string;
  project: string | null;
  search: VariablesSearch;
  onSearch: (patch: Partial<VariablesSearch>) => void;
}) {
  const can = useRights(org);
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const names = useProjectNames(org);
  const facet = facetOf(project, search.project);
  const filter = { kind: search.kind, q: search.q?.trim() || undefined };
  const own = useQuery({
    ...projectVariablesQuery(org, project ?? "", search.environment),
    enabled: Boolean(project),
  });
  const across = useInfiniteQuery({ ...orgVariablesQuery(org, facet, filter), enabled: !project });
  const environments = useQuery({ ...environmentsQuery(org, project ?? ""), enabled: Boolean(project) }).data ?? [];
  const query = (search.q ?? "").trim().toLowerCase();
  const rows: Variable[] | undefined = project
    ? own.data?.filter(
        (row) => (!search.kind || row.kind === search.kind) && (!query || row.name.toLowerCase().includes(query)),
      )
    : across.data?.pages.flatMap((page) => page.items);
  const list = project ? own : across;
  const [adding, setAdding] = useCreateDialog();
  const [editing, setEditing] = useState<Variable>();
  const [deleting, setDeleting] = useState<Variable>();
  const projectName = project ? names.get(project) : undefined;
  const editable = project
    ? can.project(project, "values.edit")
    : can.org("values.edit") || can.projectsWhere("values.edit").length > 0;
  const add = editable && (
    <Button size="sm" onClick={() => setAdding(true)}>
      <Plus /> Add variable
    </Button>
  );
  // Inside a project the organization's own are read-only: they change for
  // every project, at organization level.
  const changes = (row: Variable) => row.can.includes("edit") && !(project && row.level === "organization");
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set());
  const [confirming, setConfirming] = useState(false);
  const deletable = (rows ?? []).filter((row) => selected.has(row.id) && changes(row));
  const chosenCount = (rows ?? []).filter((row) => selected.has(row.id)).length;
  // Without `fallback`, the API keeps a value that checks still read: a
  // bulk delete never silently moves a check onto a broader value.
  const removeEach = useEachAction(
    (row: Variable) =>
      row.projectSlug
        ? unwrap(
            api.DELETE("/api/v1/orgs/{org}/projects/{project}/variables/{id}", {
              params: { path: { org, project: row.projectSlug, id: row.id }, query: { fallback: false } },
            }),
          )
        : unwrap(
            api.DELETE("/api/v1/orgs/{org}/variables/{id}", {
              params: { path: { org, id: row.id }, query: { fallback: false } },
            }),
          ),
    { noun: ["variable", "variables"], done: "deleted", invalidates: invalidatesValues(org) },
  );
  const active = (search.kind ? 1 : 0) + (query ? 1 : 0) + (search.environment ? 1 : 0) + facet.length;
  const clear = () => onSearch({ kind: undefined, q: undefined, environment: undefined, project: undefined });
  const columns: Column<Variable>[] = [
    {
      id: "name",
      header: "Name",
      width: "w-72 max-w-72",
      cell: (row) => (
        <span className="flex min-w-0 items-center gap-2">
          <button
            type="button"
            className={cn(
              "min-w-0 truncate text-start font-mono type-meta font-medium",
              rowLink,
              row.hiddenBy && "text-muted-foreground line-through",
            )}
            onClick={() => onSearch({ value: row.id })}
          >
            {row.name}
          </button>
          {row.hiddenBy && (
            <Badge variant="outline" className="shrink-0">
              {hiddenLabel(row, projectName)}
            </Badge>
          )}
        </span>
      ),
    },
    { id: "value", header: "Value", grow: true, cell: (row) => <ValueCell row={row} /> },
    ...(project
      ? [
          {
            id: "scope",
            header: "Scope",
            width: "w-48 max-w-48",
            hideBelow: "md" as const,
            cell: (row: Variable) => <Truncate>{scopeOf(row, organization.name)}</Truncate>,
          },
        ]
      : [
          projectColumn<Variable>(org, names, (row) => row.projectSlug, {
            empty: <span className="text-muted-foreground">Every project</span>,
          }),
          {
            id: "environment",
            header: "Environment",
            width: "w-40 max-w-40",
            hideBelow: "lg" as const,
            cell: (row: Variable) =>
              row.environment ? (
                <Truncate className="font-mono type-meta">{row.environment}</Truncate>
              ) : row.projectSlug ? (
                <span className="text-muted-foreground">Every environment</span>
              ) : null,
          },
        ]),
    {
      id: "used",
      header: "Used by",
      align: "end",
      width: "w-28",
      cell: (row) =>
        row.usedBy === 0 ? (
          <span className="text-faint">Not used</span>
        ) : (
          <button
            type="button"
            className={`tabular-nums text-link hover:underline ${aboveRowLink}`}
            onClick={() => onSearch({ value: row.id })}
          >
            {plural(row.usedBy, "check")}
          </button>
        ),
    },
    {
      id: "updated",
      header: "Updated",
      align: "end",
      hideBelow: "xl",
      cell: (row) => <Timestamp iso={row.updatedAt} className="text-muted-foreground" />,
    },
    ...((rows ?? []).some(changes)
      ? [
          {
            id: "actions",
            header: <span className="sr-only">Actions</span>,
            width: "w-20",
            cell: (row: Variable) =>
              changes(row) && (
                <div className={`flex justify-end gap-1 ${aboveRowLink}`}>
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={row.kind === "secret" && !row.store ? `Replace ${row.name}` : `Edit ${row.name}`}
                    onClick={() => setEditing(row)}
                  >
                    <Pencil />
                  </Button>
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    aria-label={`Delete ${row.name}`}
                    onClick={() => setDeleting(row)}
                  >
                    <Trash2 />
                  </Button>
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
          project ? (
            <>
              What {projectName ?? "the project"}'s checks read {reads}: each name from the check's environment first,
              then the project, then {organization.name}. Secrets are never shown and are scrubbed from every result.
            </>
          ) : (
            <>
              Values checks read {reads}: {organization.name}'s own, which every project reads, and each project's.
              Secrets are never shown and are scrubbed from every result.
            </>
          )
        }
      >
        <SearchField
          value={search.q ?? ""}
          onChange={(q) => onSearch({ q: q || undefined })}
          placeholder="Search names"
        />
        <FacetFilter
          title="Kind"
          multiple={false}
          options={[
            { value: "plain" as const, label: "Variable" },
            { value: "secret" as const, label: "Secret" },
          ]}
          value={search.kind ? [search.kind] : []}
          onChange={(next) => onSearch({ kind: next[0] })}
        />
        {project && environments.length > 0 && (
          <FacetFilter
            title="Environment"
            multiple={false}
            options={environments.map((e) => ({ value: e.name, label: e.name }))}
            value={search.environment ? [search.environment] : []}
            onChange={(next) => onSearch({ environment: next[0] })}
          />
        )}
        {!project && <ProjectFilter org={org} value={facet} onChange={(value) => onSearch({ project: value })} />}
        {(rows?.length ?? 0) > 0 && add}
      </PanelToolbar>
      <DataTable
        label={project ? `${projectName ?? "The project"}'s variables` : "Variables"}
        rows={rows}
        loading={list.isPending}
        error={list.error}
        onRetry={() => void list.refetch()}
        rowKey={(row) => row.id}
        selection={editable ? { selected, onChange: setSelected } : undefined}
        activeKey={search.value}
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
          active > 0 ? (
            <EmptyState
              title={
                search.environment && active === 1
                  ? `Nothing for ${search.environment}'s checks to read.`
                  : "No variables match these filters."
              }
              action={
                <Button variant="outline" size="sm" onClick={clear}>
                  Clear filters
                </Button>
              }
            />
          ) : (
            <EmptyState
              icon={Braces}
              title="No variables yet"
              description={
                project
                  ? `A variable gives ${projectName ?? "the project"}'s checks a value such as a base URL; a secret keeps a token or password out of its definitions and its results.`
                  : `A variable shares a value such as a base URL across checks; a secret keeps a token or password out of every definition and every result.`
              }
              action={add}
            />
          )
        }
      />
      <SelectionBar
        label="Selected variables"
        count={chosenCount}
        noun={["variable", "variables"]}
        onClear={() => setSelected(new Set())}
      >
        <Button
          size="sm"
          variant="outline"
          disabled={removeEach.isPending || deletable.length === 0}
          onClick={() => setConfirming(true)}
        >
          <Trash2 /> Delete
        </Button>
      </SelectionBar>
      <ConfirmDialog
        open={confirming}
        onOpenChange={setConfirming}
        title={`Delete ${plural(deletable.length, "variable")}?`}
        description="One a check still reads is kept; open it to see what reads it and delete it there. This cannot be undone."
        action={`Delete ${plural(deletable.length, "variable")}`}
        onConfirm={async () => {
          // A refusal is reported in a toast naming how many went; the dialog closes either way.
          await removeEach.mutateAsync(deletable).catch(() => undefined);
          setSelected(new Set());
        }}
      />
      <VariableSheet
        org={org}
        project={project}
        id={search.value}
        rows={rows ?? []}
        onOpen={(value) => onSearch({ value })}
        onEdit={setEditing}
        onDelete={setDeleting}
      />
      {editable && (
        <AddVariableDialog
          key={`${search.environment ?? "every"}:${search.kind ?? ""}`}
          org={org}
          project={project}
          kind={search.kind}
          environment={search.environment}
          open={adding}
          onOpenChange={setAdding}
        />
      )}
      <EditVariableDialog
        key={editing?.id ?? "none"}
        org={org}
        row={editing}
        onOpenChange={(open) => !open && setEditing(undefined)}
      />
      <DeleteVariable
        key={deleting?.id ?? "none"}
        org={org}
        row={deleting}
        onOpenChange={(open) => !open && setDeleting(undefined)}
        onDeleted={() => deleting?.id === search.value && onSearch({ value: undefined })}
      />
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
