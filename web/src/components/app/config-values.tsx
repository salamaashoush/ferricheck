import { useState } from "react";
import type { ReactNode } from "react";
import { Lock, Pencil, Plus, Trash2 } from "lucide-react";
import { cn } from "cn";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys } from "#/api/queries";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { DataTable } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { SettingsCard } from "#/components/app/settings";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";

/** Where a value is defined: the organization, a project, or one of its environments. */
export type ValueScope = { projectId: string | null; environmentId: string | null };

type Row =
  | { kind: "variable"; id: string; name: string; value: string; updatedAt: string }
  | { kind: "secret"; id: string; name: string; updatedAt: string };

/** `UPPER_SNAKE_CASE` as it is typed, which secret and variable names must be. */
export function valueName(text: string) {
  return text.toUpperCase().replace(/[^A-Z0-9_]/g, "_");
}

/** Whether a secret or variable is defined at exactly `scope`. */
export function atScope(value: { projectId?: string | null; environmentId?: string | null }, scope: ValueScope) {
  return (value.projectId ?? null) === scope.projectId && (value.environmentId ?? null) === scope.environmentId;
}

function AddValueDialog({
  org,
  label,
  scope,
  allowSecrets,
  open,
  onOpenChange,
}: {
  org: string;
  label: string;
  scope: ValueScope;
  allowSecrets: boolean;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [name, setName] = useState("");
  const [value, setValue] = useState("");
  const [secret, setSecret] = useState(false);
  const create = useAction(
    () => {
      const project = scope.projectId;
      if (!project)
        return secret
          ? unwrap(api.POST("/api/v1/orgs/{org}/secrets", { params: { path: { org } }, body: { name, value } }))
          : unwrap(api.POST("/api/v1/orgs/{org}/variables", { params: { path: { org } }, body: { name, value } }));
      const body = { name, value, environmentId: scope.environmentId };
      const params = { path: { org, project } };
      return secret
        ? unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/secrets", { params, body }))
        : unwrap(api.POST("/api/v1/orgs/{org}/projects/{project}/variables", { params, body }));
    },
    {
      success: secret ? `Secret ${name} saved` : `Variable ${name} saved`,
      invalidates: [
        [...keys.org(org), "variables"],
        [...keys.org(org), "secrets"],
      ],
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
          setValue("");
          setSecret(false);
        }
      }}
      title={`Add to ${label.charAt(0).toLowerCase()}${label.slice(1)}`}
      description="Checks read it as {{NAME}} or process.env.NAME."
      submitLabel={secret ? "Add secret" : "Add variable"}
      errorTitle={secret ? "Secret not saved" : "Variable not saved"}
      submitDisabled={!name.trim() || !value}
      onSubmit={() => create.mutateAsync(undefined)}
    >
      <Field>
        <FieldLabel htmlFor="value-name">Name</FieldLabel>
        <DialogField name="name">
          {(error) => (
            <Input
              id="value-name"
              placeholder="BASE_URL"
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
        <DialogField name="value">
          {(error) => (
            <Input
              id="value-value"
              placeholder={secret ? "Never shown again" : "https://staging.example.com"}
              type={secret ? "password" : "text"}
              autoComplete="off"
              spellCheck={false}
              value={value}
              onChange={(e) => setValue(e.target.value)}
              className="font-mono"
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
      {allowSecrets && (
        <Field orientation="horizontal" className="justify-between">
          <div className="flex flex-col gap-1">
            <FieldLabel htmlFor="value-secret">Secret</FieldLabel>
            <FieldDescription>Encrypted, never shown again, and scrubbed from every result.</FieldDescription>
          </div>
          <Switch id="value-secret" checked={secret} onCheckedChange={setSecret} />
        </Field>
      )}
    </FormDialog>
  );
}

function EditValueDialog({
  org,
  scope,
  row,
  onOpenChange,
}: {
  org: string;
  scope: ValueScope;
  row: Row | undefined;
  onOpenChange: (open: boolean) => void;
}) {
  const [draft, setDraft] = useState(row?.kind === "variable" ? row.value : "");
  const update = useAction(
    () => {
      const id = row?.id ?? "";
      const body = { value: draft };
      const project = scope.projectId;
      if (!project)
        return row?.kind === "secret"
          ? unwrap(api.PUT("/api/v1/orgs/{org}/secrets/{id}", { params: { path: { org, id } }, body }))
          : unwrap(api.PUT("/api/v1/orgs/{org}/variables/{id}", { params: { path: { org, id } }, body }));
      const params = { path: { org, project, id } };
      return row?.kind === "secret"
        ? unwrap(api.PUT("/api/v1/orgs/{org}/projects/{project}/secrets/{id}", { params, body }))
        : unwrap(api.PUT("/api/v1/orgs/{org}/projects/{project}/variables/{id}", { params, body }));
    },
    {
      success: "Saved",
      invalidates: [
        [...keys.org(org), "variables"],
        [...keys.org(org), "secrets"],
      ],
      inline: true,
    },
  );
  const secret = row?.kind === "secret";
  return (
    <FormDialog
      open={row !== undefined}
      onOpenChange={onOpenChange}
      title={secret ? `Replace ${row?.name}` : `Edit ${row?.name}`}
      description="The next run of every check that reads it gets the new value."
      submitLabel={secret ? "Replace secret" : "Save variable"}
      errorTitle="Not saved"
      submitDisabled={secret && !draft}
      onSubmit={() => update.mutateAsync(undefined)}
      size="sm"
    >
      <Field>
        <FieldLabel htmlFor="value-draft">{secret ? "New value" : "Value"}</FieldLabel>
        <DialogField name="value">
          {(error) => (
            <Input
              id="value-draft"
              type={secret ? "password" : "text"}
              autoComplete="off"
              spellCheck={false}
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              className="font-mono"
              aria-invalid={Boolean(error) || undefined}
            />
          )}
        </DialogField>
      </Field>
    </FormDialog>
  );
}

/**
 * The secrets and variables defined at one scope, as a settings card:
 * variables in clear and editable, secrets write-only. Without `secrets`,
 * only variables are listed and added. Adding and editing happen in dialogs.
 */
export function ValuesCard({
  org,
  title,
  description,
  label,
  scope,
  variables,
  secrets,
  canEdit,
  empty,
  actions,
  id,
  overridden,
  readOnlyHint = "Only admins can change these.",
}: {
  org: string;
  title: ReactNode;
  description?: ReactNode;
  /** The table's accessible name. */
  label: string;
  scope: ValueScope;
  variables: Schemas["Variable"][];
  secrets?: Schemas["Secret"][];
  canEdit: boolean;
  empty: ReactNode;
  /** More header actions, beside Add. */
  actions?: ReactNode;
  id?: string;
  /** Names a narrower scope sets too, marked "Overridden here" because its checks read that value instead. */
  overridden?: Set<string>;
  /** Why the card cannot be changed, for those who cannot. */
  readOnlyHint?: ReactNode;
}) {
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<Row>();
  const rows: Row[] = [
    ...variables.map((v): Row => ({
      kind: "variable",
      id: v.id,
      name: v.name,
      value: v.value,
      updatedAt: v.updatedAt,
    })),
    ...(secrets ?? []).map((s): Row => ({ kind: "secret", id: s.id, name: s.name, updatedAt: s.updatedAt })),
  ].sort((a, b) => a.name.localeCompare(b.name));
  const remove = useAction(
    (row: Row) => {
      const project = scope.projectId;
      if (!project)
        return row.kind === "secret"
          ? unwrap(api.DELETE("/api/v1/orgs/{org}/secrets/{id}", { params: { path: { org, id: row.id } } }))
          : unwrap(api.DELETE("/api/v1/orgs/{org}/variables/{id}", { params: { path: { org, id: row.id } } }));
      const params = { path: { org, project, id: row.id } };
      return row.kind === "secret"
        ? unwrap(api.DELETE("/api/v1/orgs/{org}/projects/{project}/secrets/{id}", { params }))
        : unwrap(api.DELETE("/api/v1/orgs/{org}/projects/{project}/variables/{id}", { params }));
    },
    {
      success: "Deleted",
      invalidates: [
        [...keys.org(org), "variables"],
        [...keys.org(org), "secrets"],
      ],
      inline: true,
    },
  );
  const noun = secrets ? "value" : "variable";
  return (
    <>
      <SettingsCard
        id={id}
        title={title}
        description={description}
        hint={canEdit ? undefined : readOnlyHint}
        headerActions={
          (canEdit || actions) && (
            <>
              {actions}
              {canEdit && (
                <Button
                  size="sm"
                  variant="outline"
                  onClick={() => setAdding(true)}
                  aria-label={`Add ${noun} to ${label}`}
                >
                  <Plus /> Add {noun}
                </Button>
              )}
            </>
          )
        }
        list={
          <DataTable
            bare
            label={label}
            rows={rows}
            rowKey={(row) => `${row.kind}-${row.id}`}
            empty={<EmptyState variant="inline" title={empty} />}
            columns={[
              {
                id: "name",
                header: "Name",
                cell: (row) => (
                  <span className="inline-flex items-center gap-2">
                    <span
                      className={cn(
                        "font-mono type-meta font-medium",
                        overridden?.has(row.name) && "text-muted-foreground line-through",
                      )}
                    >
                      {row.name}
                    </span>
                    {overridden?.has(row.name) && <Badge variant="outline">Overridden here</Badge>}
                  </span>
                ),
              },
              {
                id: "value",
                header: "Value",
                grow: true,
                cell: (row) =>
                  row.kind === "secret" ? (
                    <span className="inline-flex items-center gap-1.5 text-muted-foreground">
                      <Lock className="size-3.5" aria-hidden /> Secret, never shown
                    </span>
                  ) : (
                    <span className="block truncate font-mono type-meta" title={row.value}>
                      {row.value}
                    </span>
                  ),
              },
              {
                id: "updated",
                header: "Updated",
                hideBelow: "md",
                cell: (row) => <Timestamp iso={row.updatedAt} className="text-muted-foreground" />,
              },
              ...(canEdit
                ? [
                    {
                      id: "actions",
                      header: <span className="sr-only">Actions</span>,
                      align: "end" as const,
                      cell: (row: Row) => (
                        <div className="flex justify-end gap-1">
                          <Button
                            variant="ghost"
                            size="icon-sm"
                            aria-label={row.kind === "secret" ? `Replace ${row.name}` : `Edit ${row.name}`}
                            onClick={() => setEditing(row)}
                          >
                            <Pencil />
                          </Button>
                          <ConfirmDialog
                            title={`Delete ${row.name}?`}
                            description="Checks that read it here fall back to a broader scope's value, or fail without one."
                            action={row.kind === "secret" ? "Delete secret" : "Delete variable"}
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
            ]}
          />
        }
      />
      {canEdit && (
        <AddValueDialog
          org={org}
          label={label}
          scope={scope}
          allowSecrets={secrets !== undefined}
          open={adding}
          onOpenChange={setAdding}
        />
      )}
      <EditValueDialog
        key={editing ? `${editing.kind}-${editing.id}` : "none"}
        org={org}
        scope={scope}
        row={editing}
        onOpenChange={(open) => !open && setEditing(undefined)}
      />
    </>
  );
}
