import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Layers, Pencil, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import { environmentsQuery, keys, projectsQuery, secretsQuery, variablesQuery } from "#/api/queries";
import { ValuesCard, atScope } from "#/components/app/config-values";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { PageHeader } from "#/components/app/page";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";

export const Route = createFileRoute("/_app/$org/$project/settings/environments")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(environmentsQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(variablesQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(secretsQuery(params.org, params.project)),
    ]),
  staticData: { crumb: "Environments" },
  head: () => ({ meta: [{ title: "Environments · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Environments,
});

/** Lowercase letters, digits, dashes and underscores, as `deploy --environment` names it. */
function environmentName(text: string) {
  return text.toLowerCase().replace(/[^a-z0-9_-]/g, "-");
}

function EnvironmentNameField({ value, onChange }: { value: string; onChange: (value: string) => void }) {
  return (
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
            value={value}
            onChange={(e) => onChange(environmentName(e.target.value))}
            className="font-mono"
            autoComplete="off"
            spellCheck={false}
            aria-invalid={Boolean(error) || undefined}
          />
        )}
      </DialogField>
    </Field>
  );
}

function AddEnvironmentDialog({
  org,
  project,
  open,
  onOpenChange,
}: {
  org: string;
  project: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [name, setName] = useState("");
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/environments", {
          params: { path: { org, project } },
          body: { name },
        }),
      ),
    {
      success: (environment) => `Environment ${environment.name} created`,
      invalidates: [[...keys.org(org), "environments"]],
      inline: true,
    },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setName("");
      }}
      size="sm"
      title="Add an environment"
      description="Staging and production, say: one script monitors both, as one check in each, each with its own values."
      submitLabel="Add environment"
      errorTitle="Environment not added"
      submitDisabled={!name.trim()}
      onSubmit={() => create.mutateAsync(undefined)}
    >
      <EnvironmentNameField value={name} onChange={setName} />
    </FormDialog>
  );
}

function RenameEnvironmentDialog({
  org,
  environment,
  open,
  onOpenChange,
}: {
  org: string;
  environment: Schemas["Environment"];
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [name, setName] = useState(environment.name);
  const rename = useAction(
    () =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/projects/{project}/environments/{id}", {
          params: { path: { org, project: environment.projectId, id: environment.id } },
          body: { name },
        }),
      ),
    { success: "Environment renamed", invalidates: [[...keys.org(org), "environments"]], inline: true },
  );
  return (
    <FormDialog
      open={open}
      onOpenChange={(next) => {
        onOpenChange(next);
        if (!next) setName(environment.name);
      }}
      size="sm"
      title={`Rename ${environment.name}`}
      description="Checks keep running in it; deploys must use the new name from now on."
      submitLabel="Rename environment"
      errorTitle="Not renamed"
      submitDisabled={!name.trim() || name === environment.name}
      onSubmit={() => rename.mutateAsync(undefined)}
    >
      <EnvironmentNameField value={name} onChange={setName} />
    </FormDialog>
  );
}

function EnvironmentCard({
  org,
  environment,
  variables,
  secrets,
  admin,
}: {
  org: string;
  environment: Schemas["Environment"];
  variables: Schemas["Variable"][];
  secrets: Schemas["Secret"][];
  admin: boolean;
}) {
  const [renaming, setRenaming] = useState(false);
  const scope = { projectId: environment.projectId, environmentId: environment.id };
  const remove = useAction(
    () =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/projects/{project}/environments/{id}", {
          params: { path: { org, project: environment.projectId, id: environment.id } },
        }),
      ),
    {
      success: `Environment ${environment.name} deleted`,
      invalidates: [
        [...keys.org(org), "environments"],
        [...keys.org(org), "variables"],
        [...keys.org(org), "secrets"],
      ],
      inline: true,
    },
  );
  const checks = `${environment.checks} ${environment.checks === 1 ? "check runs" : "checks run"} in it.`;
  return (
    <>
      <ValuesCard
        id={`environment-${environment.id}`}
        org={org}
        title={<span className="font-mono">{environment.name}</span>}
        description={`${checks} Its values override the project's for those checks.`}
        label={`Values of ${environment.name}`}
        scope={scope}
        variables={variables.filter((v) => atScope(v, scope))}
        secrets={secrets.filter((s) => atScope(s, scope))}
        canEdit={admin}
        empty="No values of its own. Its checks read the project's."
        actions={
          admin && (
            <>
              <Button
                variant="ghost"
                size="icon-sm"
                aria-label={`Rename ${environment.name}`}
                onClick={() => setRenaming(true)}
              >
                <Pencil />
              </Button>
              <ConfirmDialog
                title={`Delete ${environment.name}?`}
                description="Its variables and secrets are deleted with it. An environment checks still run in cannot be deleted; move them first."
                action="Delete environment"
                onConfirm={() => remove.mutateAsync(undefined)}
              >
                <Button variant="ghost" size="icon-sm" aria-label={`Delete ${environment.name}`}>
                  <Trash2 />
                </Button>
              </ConfirmDialog>
            </>
          )
        }
      />
      {admin && (
        <RenameEnvironmentDialog org={org} environment={environment} open={renaming} onOpenChange={setRenaming} />
      )}
    </>
  );
}

function Environments() {
  const { org, project: slug } = Route.useParams();
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: variables } = useSuspenseQuery(variablesQuery(org, slug));
  const { data: secrets } = useSuspenseQuery(secretsQuery(org, slug));
  const { data: environments } = useSuspenseQuery(environmentsQuery(org, slug));
  const [adding, setAdding] = useState(false);
  const project = projects.find((p) => p.slug === slug);
  const admin = project?.can.includes("values.edit") ?? false;
  return (
    <>
      <PageHeader
        title="Environments"
        description="Staging and production, say: one script monitors both, as one check in each, each with its own values. An environment's values override the project's for its checks."
        actions={
          admin && (
            <Button onClick={() => setAdding(true)}>
              <Plus /> Add environment
            </Button>
          )
        }
      />
      {environments.length === 0 && (
        <SettingsCard
          id="environments"
          title="Environments"
          list={
            <EmptyState
              icon={Layers}
              title="No environments yet"
              description="Every check runs with the project's values. Add an environment to give some checks their own base URL, accounts or keys."
            />
          }
        />
      )}
      {environments.map((environment) => (
        <EnvironmentCard
          key={environment.id}
          org={org}
          environment={environment}
          variables={variables}
          secrets={secrets}
          admin={admin}
        />
      ))}
      {admin && <AddEnvironmentDialog org={org} project={slug} open={adding} onOpenChange={setAdding} />}
    </>
  );
}
