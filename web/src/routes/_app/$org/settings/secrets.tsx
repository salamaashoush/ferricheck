import { createFileRoute } from "@tanstack/react-router";
import { useQuery, useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { KeyRound, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import { environmentsQuery, keys, projectsQuery, secretsQuery } from "#/api/queries";
import { Confirm } from "#/components/app/confirm";
import { DataTable } from "#/components/app/data-table";
import { EmptyState } from "#/components/app/empty-state";
import { FormSection } from "#/components/app/form";
import { Narrow, PageHeader, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { Timestamp } from "#/components/app/time";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";
import { Switch } from "#/components/ui/switch";
import { Textarea } from "#/components/ui/textarea";
import { ActionError } from "#/components/app/inline-alert";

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

function Secrets() {
  const { org } = Route.useParams();
  const { data: secrets } = useSuspenseQuery(secretsQuery(org));
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const environments = useQuery(environmentsQuery(org)).data ?? [];
  const [name, setName] = useState("");
  const [value, setValue] = useState("");
  const [project, setProject] = useState("all");
  const [replacing, setReplacing] = useState<string>();
  const [replacement, setReplacement] = useState("");
  // A password field drops line breaks, which PEM keys and certificates need.
  const [multiline, setMultiline] = useState(false);
  const invalidates = [[...keys.org(org), "secrets"]];
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/secrets", {
          params: { path: { org } },
          body: {
            name: name.trim().toUpperCase(),
            value,
            projectId: project === "all" ? null : project,
          },
        }),
      ),
    {
      success: "Secret saved",
      invalidates,
      onSuccess: () => {
        setName("");
        setValue("");
      },
      inline: true,
    },
  );
  const update = useAction(
    (id: string) =>
      unwrap(
        api.PUT("/api/v1/orgs/{org}/secrets/{id}", {
          params: { path: { org, id } },
          body: { value: replacement },
        }),
      ),
    {
      success: "Secret replaced",
      invalidates,
      onSuccess: () => {
        setReplacing(undefined);
        setReplacement("");
      },
      inline: true,
    },
  );
  const remove = useAction(
    (id: string) => unwrap(api.DELETE("/api/v1/orgs/{org}/secrets/{id}", { params: { path: { org, id } } })),
    {
      success: "Secret deleted",
      invalidates,
    },
  );
  const projectName = new Map(projects.map((p) => [p.id, p.name]));
  const environmentName = new Map(environments.map((e) => [e.id, e.name]));
  return (
    <Narrow>
      <PageHeader
        title="Secrets"
        description={
          <>
            Reference them as <code className="font-mono type-meta">{"{{NAME}}"}</code> in HTTP checks or{" "}
            <code className="font-mono type-meta">process.env.NAME</code> in browser checks. A runner receives only the
            secrets the check it runs mentions, and scrubs them from every result. A name is either a secret or a
            variable at one scope; values that need no hiding, like a base URL, belong under Variables.
          </>
        }
      />
      <form
        method="post"
        onSubmit={(event) => {
          event.preventDefault();
          if (name.trim() && value) create.mutate(undefined);
        }}
      >
        <FormSection
          title="Add a secret"
          description="Values are encrypted at rest and never shown again."
          actions={
            <Button type="submit" size="sm" disabled={!name.trim() || !value || create.isPending}>
              <Plus /> Add secret
            </Button>
          }
        >
          <ActionError action={create} title="Secret not added" />
          <div className="grid gap-4 sm:grid-cols-2">
            <Field>
              <FieldLabel htmlFor="secret-name">Name</FieldLabel>
              <Input
                id="secret-name"
                placeholder="API_TOKEN"
                value={name}
                onChange={(e) => setName(e.target.value.toUpperCase().replace(/[^A-Z0-9_]/g, "_"))}
                className="font-mono"
              />
            </Field>
            <Field>
              <FieldLabel htmlFor="secret-value">Value</FieldLabel>
              {multiline ? (
                <Textarea
                  id="secret-value"
                  rows={4}
                  spellCheck={false}
                  placeholder="-----BEGIN PRIVATE KEY-----"
                  className="max-h-48 font-mono text-xs"
                  value={value}
                  onChange={(e) => setValue(e.target.value)}
                  autoComplete="off"
                />
              ) : (
                <Input
                  id="secret-value"
                  type="password"
                  value={value}
                  onChange={(e) => setValue(e.target.value)}
                  autoComplete="off"
                />
              )}
            </Field>
          </div>
          <Field orientation="horizontal">
            <Switch id="secret-multiline" checked={multiline} onCheckedChange={setMultiline} />
            <FieldLabel htmlFor="secret-multiline">Several lines, such as a private key or certificate</FieldLabel>
          </Field>
          <Field>
            <FieldLabel>Scope</FieldLabel>
            <Select value={project} onValueChange={setProject}>
              <SelectTrigger aria-label="Scope" className="w-56">
                <SelectValue />
              </SelectTrigger>
              <SelectContent>
                <SelectItem value="all">Every project</SelectItem>
                {projects.map((p) => (
                  <SelectItem key={p.id} value={p.id}>
                    {p.name}
                  </SelectItem>
                ))}
              </SelectContent>
            </Select>
            <FieldDescription>Only checks in this scope can read it.</FieldDescription>
          </Field>
        </FormSection>
      </form>

      <Section id="secrets" title="Secrets">
        <DataTable
          label="Secrets"
          rows={secrets}
          rowKey={(secret) => secret.id}
          empty={
            <EmptyState
              icon={KeyRound}
              title="No secrets yet"
              description="Add one above to keep tokens and passwords out of check definitions."
            />
          }
          columns={[
            {
              id: "name",
              header: "Name",
              cell: (secret) => <span className="font-mono type-meta font-medium">{secret.name}</span>,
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
              grow: true,
              cell: (secret) =>
                replacing === secret.id ? (
                  <form
                    method="post"
                    className="flex flex-wrap justify-end gap-2"
                    onSubmit={(event) => {
                      event.preventDefault();
                      if (replacement) update.mutate(secret.id);
                    }}
                  >
                    <ActionError action={update} title="Secret not replaced" className="w-full" />
                    {multiline ? (
                      <Textarea
                        autoFocus
                        rows={2}
                        spellCheck={false}
                        aria-label={`New value for ${secret.name}`}
                        placeholder="New value"
                        value={replacement}
                        onChange={(e) => setReplacement(e.target.value)}
                        className="max-h-32 w-64 font-mono text-xs"
                      />
                    ) : (
                      <Input
                        type="password"
                        autoFocus
                        aria-label={`New value for ${secret.name}`}
                        placeholder="New value"
                        value={replacement}
                        onChange={(e) => setReplacement(e.target.value)}
                        className="h-8 w-44"
                      />
                    )}
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      onClick={() => {
                        update.reset();
                        setReplacing(undefined);
                      }}
                    >
                      Cancel
                    </Button>
                    <Button type="submit" size="sm" disabled={!replacement || update.isPending}>
                      Save
                    </Button>
                  </form>
                ) : (
                  <div className="flex justify-end gap-1">
                    <Button
                      variant="ghost"
                      size="sm"
                      onClick={() => {
                        update.reset();
                        setReplacing(secret.id);
                      }}
                    >
                      Replace
                    </Button>
                    <Confirm
                      title={`Delete ${secret.name}?`}
                      description="Checks that use it will fail to authenticate."
                      action="Delete secret"
                      onConfirm={() => remove.mutate(secret.id)}
                    >
                      <Button variant="ghost" size="icon-sm" aria-label={`Delete ${secret.name}`}>
                        <Trash2 />
                      </Button>
                    </Confirm>
                  </div>
                ),
            },
          ]}
        />
      </Section>
    </Narrow>
  );
}
