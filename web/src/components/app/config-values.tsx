import { useState } from "react";
import { Lock, Pencil, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { keys } from "#/api/queries";
import { Confirm } from "#/components/app/confirm";
import { DataTable } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";
import { Label } from "#/components/ui/label";
import { ActionError } from "#/components/app/inline-alert";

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

/**
 * The secrets and variables defined at one scope: variables in clear and
 * editable, secrets write-only. Without `secrets`, only variables are listed
 * and added.
 */
export function ValuesTable({
  org,
  label,
  scope,
  variables,
  secrets,
  canEdit,
  empty,
}: {
  org: string;
  label: string;
  scope: ValueScope;
  variables: Schemas["Variable"][];
  secrets?: Schemas["Secret"][];
  canEdit: boolean;
  empty: string;
}) {
  const [editing, setEditing] = useState<string>();
  const [draft, setDraft] = useState("");
  const [name, setName] = useState("");
  const [value, setValue] = useState("");
  const [secret, setSecret] = useState(false);
  const invalidates = [
    [...keys.org(org), "variables"],
    [...keys.org(org), "secrets"],
  ];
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
  const where = { projectId: scope.projectId, environmentId: scope.environmentId };

  const create = useAction(
    () =>
      secret
        ? unwrap(api.POST("/api/v1/orgs/{org}/secrets", { params: { path: { org } }, body: { name, value, ...where } }))
        : unwrap(
            api.POST("/api/v1/orgs/{org}/variables", { params: { path: { org } }, body: { name, value, ...where } }),
          ),
    {
      success: secret ? `Secret ${name} saved` : `Variable ${name} saved`,
      invalidates,
      onSuccess: () => {
        setName("");
        setValue("");
      },
      inline: true,
    },
  );
  const update = useAction(
    (row: Row) =>
      row.kind === "secret"
        ? unwrap(
            api.PUT("/api/v1/orgs/{org}/secrets/{id}", {
              params: { path: { org, id: row.id } },
              body: { value: draft },
            }),
          )
        : unwrap(
            api.PUT("/api/v1/orgs/{org}/variables/{id}", {
              params: { path: { org, id: row.id } },
              body: { value: draft },
            }),
          ),
    {
      success: "Saved",
      invalidates,
      onSuccess: () => {
        setEditing(undefined);
        setDraft("");
      },
      inline: true,
    },
  );
  const remove = useAction(
    (row: Row) =>
      row.kind === "secret"
        ? unwrap(api.DELETE("/api/v1/orgs/{org}/secrets/{id}", { params: { path: { org, id: row.id } } }))
        : unwrap(api.DELETE("/api/v1/orgs/{org}/variables/{id}", { params: { path: { org, id: row.id } } })),
    { success: "Deleted", invalidates },
  );
  const field = label.toLowerCase().replace(/[^a-z0-9]+/g, "-");

  return (
    <DataTable
      label={label}
      rows={rows}
      rowKey={(row) => `${row.kind}-${row.id}`}
      empty={<EmptyState variant="inline" title={empty} />}
      footerWhenEmpty={canEdit}
      footer={
        canEdit && (
          <form
            method="post"
            className="flex flex-wrap items-center gap-2 border-t bg-sunken px-4 py-2.5"
            onSubmit={(event) => {
              event.preventDefault();
              if (name.trim() && value) create.mutate(undefined);
            }}
          >
            <ActionError
              action={create}
              title={secret ? "Secret not saved" : "Variable not saved"}
              className="w-full"
            />
            <Input
              aria-label={`New name in ${label}`}
              placeholder="BASE_URL"
              value={name}
              onChange={(e) => setName(valueName(e.target.value))}
              className="h-8 w-44 bg-card font-mono text-xs"
            />
            <Input
              aria-label={`New value in ${label}`}
              placeholder={secret ? "Never shown again" : "https://staging.example.com"}
              type={secret ? "password" : "text"}
              autoComplete="off"
              value={value}
              onChange={(e) => setValue(e.target.value)}
              className="h-8 min-w-40 flex-1 bg-card font-mono text-xs"
            />
            {secrets && (
              <div className="flex items-center gap-2">
                <Switch
                  id={`${field}-secret`}
                  aria-label={`Add as a secret to ${label}`}
                  checked={secret}
                  onCheckedChange={setSecret}
                />
                <Label htmlFor={`${field}-secret`}>Secret</Label>
              </div>
            )}
            <Button type="submit" variant="outline" size="sm" disabled={!name.trim() || !value || create.isPending}>
              <Plus /> {secret ? "Add secret" : "Add variable"}
            </Button>
          </form>
        )
      }
      columns={[
        {
          id: "name",
          header: "Name",
          cell: (row) => <span className="font-mono type-meta font-medium">{row.name}</span>,
        },
        {
          id: "value",
          header: "Value",
          grow: true,
          cell: (row) =>
            editing === `${row.kind}-${row.id}` ? (
              <form
                method="post"
                className="flex flex-wrap gap-2"
                onSubmit={(event) => {
                  event.preventDefault();
                  if (row.kind === "variable" || draft) update.mutate(row);
                }}
              >
                <ActionError action={update} title="Not saved" className="w-full" />
                <Input
                  autoFocus
                  type={row.kind === "secret" ? "password" : "text"}
                  autoComplete="off"
                  aria-label={`New value for ${row.name}`}
                  placeholder={row.kind === "secret" ? "New value" : undefined}
                  value={draft}
                  onChange={(e) => setDraft(e.target.value)}
                  className="h-8 flex-1 font-mono text-xs"
                />
                <Button
                  type="button"
                  variant="ghost"
                  size="sm"
                  onClick={() => {
                    update.reset();
                    setEditing(undefined);
                  }}
                >
                  Cancel
                </Button>
                <Button type="submit" size="sm" disabled={update.isPending || (row.kind === "secret" && !draft)}>
                  Save
                </Button>
              </form>
            ) : row.kind === "secret" ? (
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
                cell: (row: Row) =>
                  editing !== `${row.kind}-${row.id}` && (
                    <div className="flex justify-end gap-1">
                      <Button
                        variant="ghost"
                        size="icon-sm"
                        aria-label={row.kind === "secret" ? `Replace ${row.name}` : `Edit ${row.name}`}
                        onClick={() => {
                          update.reset();
                          setEditing(`${row.kind}-${row.id}`);
                          setDraft(row.kind === "variable" ? row.value : "");
                        }}
                      >
                        <Pencil />
                      </Button>
                      <Confirm
                        title={`Delete ${row.name}?`}
                        description="Checks that read it here fall back to a broader scope's value, or fail without one."
                        action={row.kind === "secret" ? "Delete secret" : "Delete variable"}
                        onConfirm={() => remove.mutate(row)}
                      >
                        <Button variant="ghost" size="icon-sm" aria-label={`Delete ${row.name}`}>
                          <Trash2 />
                        </Button>
                      </Confirm>
                    </div>
                  ),
              },
            ]
          : []),
      ]}
    />
  );
}
