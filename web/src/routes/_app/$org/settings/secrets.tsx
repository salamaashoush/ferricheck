import { createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { KeyRound, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { environmentsQuery, keys, orgQuery, projectsQuery, secretsQuery } from "#/api/queries";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { DataTable } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { useCreateDialog } from "#/hooks/use-create-dialog";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Switch } from "#/components/ui/switch";
import { Textarea } from "#/components/ui/textarea";

export const Route = createFileRoute("/_app/$org/settings/secrets")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(secretsQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
    ]),
  staticData: { crumb: "Secrets" },
  head: () => ({ meta: [{ title: "Secrets · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Secrets,
});

/** A password field drops line breaks, which PEM keys and certificates need, so those get a text area. */
function SecretValue({
  id,
  label,
  value,
  onChange,
  multiline,
}: {
  id: string;
  label: string;
  value: string;
  onChange: (value: string) => void;
  multiline: boolean;
}) {
  return (
    <Field>
      <FieldLabel htmlFor={id}>{label}</FieldLabel>
      <DialogField name="value">
        {(error) =>
          multiline ? (
            <Textarea
              id={id}
              rows={5}
              spellCheck={false}
              placeholder="-----BEGIN PRIVATE KEY-----"
              className="max-h-60 font-mono text-xs"
              value={value}
              onChange={(e) => onChange(e.target.value)}
              autoComplete="off"
              aria-invalid={Boolean(error) || undefined}
            />
          ) : (
            <Input
              id={id}
              type="password"
              value={value}
              onChange={(e) => onChange(e.target.value)}
              autoComplete="off"
              aria-invalid={Boolean(error) || undefined}
            />
          )
        }
      </DialogField>
    </Field>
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

function AddSecretDialog({
  org,
  projects,
  everyProject,
  open,
  onOpenChange,
}: {
  org: string;
  /** The projects the caller may add values to. */
  projects: Schemas["Project"][];
  /** The caller may add values every project reads. */
  everyProject: boolean;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [name, setName] = useState("");
  const [value, setValue] = useState("");
  const [project, setProject] = useState(everyProject ? "all" : (projects[0]?.id ?? ""));
  const [multiline, setMultiline] = useState(false);
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/secrets", {
          params: { path: { org } },
          body: { name: name.trim().toUpperCase(), value, projectId: project === "all" ? null : project },
        }),
      ),
    { success: (secret) => `Added ${secret.name}`, invalidates: [[...keys.org(org), "secrets"]], inline: true },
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
        }
      }}
      title="Add a secret"
      description="Values are encrypted at rest and never shown again."
      submitLabel="Add secret"
      errorTitle="Secret not added"
      submitDisabled={!name.trim() || !value}
      onSubmit={() => create.mutateAsync(undefined)}
    >
      <Field>
        <FieldLabel htmlFor="secret-name">Name</FieldLabel>
        <DialogField name="name" description="Capitals, digits and underscores; checks read it by this name.">
          {(error) => (
            <>
              <Input
                id="secret-name"
                placeholder="API_TOKEN"
                value={name}
                onChange={(e) => setName(e.target.value.toUpperCase().replace(/[^A-Z0-9_]/g, "_"))}
                className="font-mono"
                autoComplete="off"
                spellCheck={false}
                aria-invalid={Boolean(error) || undefined}
              />
            </>
          )}
        </DialogField>
      </Field>
      <SecretValue id="secret-value" label="Value" value={value} onChange={setValue} multiline={multiline} />
      <Multiline id="secret-multiline" checked={multiline} onChange={setMultiline} />
      <Field>
        <FieldLabel>Scope</FieldLabel>
        <Select value={project} onValueChange={setProject}>
          <SelectTrigger aria-label="Scope" className="w-full sm:w-64">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {everyProject && <SelectItem value="all">Every project</SelectItem>}
            {projects.map((p) => (
              <SelectItem key={p.id} value={p.id}>
                {p.name}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <FieldDescription>Only checks in this scope can read it.</FieldDescription>
      </Field>
    </FormDialog>
  );
}

function ReplaceSecretDialog({
  org,
  secret,
  onOpenChange,
}: {
  org: string;
  secret: Schemas["Secret"] | undefined;
  onOpenChange: (open: boolean) => void;
}) {
  const [value, setValue] = useState("");
  const [multiline, setMultiline] = useState(false);
  const update = useAction(
    () =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/secrets/{id}", {
          params: { path: { org, id: secret?.id ?? "" } },
          body: { value },
        }),
      ),
    { success: "Secret replaced", invalidates: [[...keys.org(org), "secrets"]], inline: true },
  );
  return (
    <FormDialog
      open={secret !== undefined}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) {
          setValue("");
          setMultiline(false);
        }
      }}
      title={`Replace ${secret?.name ?? "secret"}`}
      description="The next run of every check that uses it reads the new value. The old one is gone for good."
      submitLabel="Replace secret"
      errorTitle="Secret not replaced"
      submitDisabled={!value}
      onSubmit={() => update.mutateAsync(undefined)}
    >
      <SecretValue id="secret-replacement" label="New value" value={value} onChange={setValue} multiline={multiline} />
      <Multiline id="secret-replacement-multiline" checked={multiline} onChange={setMultiline} />
    </FormDialog>
  );
}

function Secrets() {
  const { org } = Route.useParams();
  const { data: secrets } = useSuspenseQuery(secretsQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const environments = useQuery(environmentsQuery(org)).data ?? [];
  const everyProject = organization.can.includes("values.edit");
  const editable = projects.filter((p) => p.can.includes("values.edit"));
  const canAdd = everyProject || editable.length > 0;
  const mayChange = (secret: Schemas["Secret"]) =>
    secret.projectId ? editable.some((p) => p.id === secret.projectId) : everyProject;
  const [adding, setAdding] = useCreateDialog();
  const [replacing, setReplacing] = useState<Schemas["Secret"]>();
  const remove = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/secrets/{id}", { params: { path: { org, id } } })),
    { success: "Secret deleted", invalidates: [[...keys.org(org), "secrets"]], inline: true },
  );
  const projectName = new Map(projects.map((p) => [p.id, p.name]));
  const environmentName = new Map(environments.map((e) => [e.id, e.name]));
  return (
    <>
      <PageHeader
        title="Secrets"
        description={
          <>
            Reference them as <code className="font-mono type-meta">{"{{NAME}}"}</code> in HTTP checks or{" "}
            <code className="font-mono type-meta">process.env.NAME</code> in browser checks. A runner receives only the
            secrets the check it runs mentions, and scrubs them from every result.
          </>
        }
      />
      <SettingsCard
        id="secrets"
        title="Secrets"
        description="Tokens, passwords and keys. A name is either a secret or a variable at one scope; values that need no hiding, like a base URL, belong under Variables."
        headerActions={
          canAdd && (
            <Button size="sm" onClick={() => setAdding(true)}>
              <Plus /> Add secret
            </Button>
          )
        }
        hint="Values are encrypted at rest and never shown again."
        list={
          <DataTable
            bare
            label="Secrets"
            rows={secrets}
            rowKey={(secret) => secret.id}
            empty={
              <EmptyState
                icon={KeyRound}
                title="No secrets yet"
                description="Add one to keep tokens and passwords out of check definitions."
                action={
                  canAdd && (
                    <Button size="sm" onClick={() => setAdding(true)}>
                      Add secret
                    </Button>
                  )
                }
              />
            }
            columns={[
              {
                id: "name",
                header: "Name",
                grow: true,
                cell: (secret) => <span className="truncate font-mono type-meta font-medium">{secret.name}</span>,
              },
              {
                id: "scope",
                header: "Scope",
                hideBelow: "sm",
                cell: (secret) => (
                  <span className="text-muted-foreground">
                    {secret.projectId ? projectName.get(secret.projectId) : "Every project"}
                    {secret.environmentId && `, ${environmentName.get(secret.environmentId) ?? "an environment"}`}
                  </span>
                ),
              },
              {
                id: "updated",
                header: "Updated",
                hideBelow: "md",
                cell: (secret) => <Timestamp iso={secret.updatedAt} className="text-muted-foreground" />,
              },
              {
                id: "actions",
                header: <span className="sr-only">Actions</span>,
                align: "end",
                cell: (secret) =>
                  mayChange(secret) && (
                    <div className="flex justify-end gap-1">
                      <Button
                        variant="ghost"
                        size="sm"
                        aria-label={`Replace ${secret.name}`}
                        onClick={() => setReplacing(secret)}
                      >
                        Replace
                      </Button>
                      <ConfirmDialog
                        title={`Delete ${secret.name}?`}
                        description="Checks that use it will fail to authenticate. This cannot be undone."
                        action="Delete secret"
                        onConfirm={() => remove.mutateAsync(secret.id)}
                      >
                        <Button variant="ghost" size="icon-sm" aria-label={`Delete ${secret.name}`}>
                          <Trash2 />
                        </Button>
                      </ConfirmDialog>
                    </div>
                  ),
              },
            ]}
          />
        }
      />
      {canAdd && (
        <AddSecretDialog
          org={org}
          projects={editable}
          everyProject={everyProject}
          open={adding}
          onOpenChange={setAdding}
        />
      )}
      <ReplaceSecretDialog org={org} secret={replacing} onOpenChange={(open) => !open && setReplacing(undefined)} />
    </>
  );
}
