import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Cable, Layers, Pencil, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import {
  environmentsQuery,
  keys,
  projectAccessQuery,
  projectsQuery,
  secretsQuery,
  trustPoliciesQuery,
  variablesQuery,
  visualSettingsQuery,
} from "#/api/queries";
import { ValuesCard, atScope } from "#/components/app/config-values";
import { ConfirmDialog, DialogField, FormDialog } from "#/components/app/dialog";
import { EmptyState } from "#/components/app/empty-state";
import { PageHeader } from "#/components/app/page";
import { ProjectAccessCards } from "#/components/app/project-access";
import { SettingsCard } from "#/components/app/settings";
import { PageSkeleton } from "#/components/app/skeletons";
import { TrustPolicies } from "#/components/app/trust-policies";
import { VisualSettingsSection } from "#/components/app/visual/settings";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";

export const Route = createFileRoute("/_app/$org/settings/projects/$projectId/")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(projectAccessQuery(params.org, params.projectId)),
      context.queryClient.ensureQueryData(variablesQuery(params.org, params.projectId)),
      context.queryClient.ensureQueryData(secretsQuery(params.org, params.projectId)),
      context.queryClient.ensureQueryData(environmentsQuery(params.org, params.projectId)),
      context.queryClient.ensureQueryData(trustPoliciesQuery(params.org, params.projectId)),
      context.queryClient.ensureQueryData(visualSettingsQuery(params.org, params.projectId)),
    ]),
  head: () => ({ meta: [{ title: "Project · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: ProjectSettings,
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
  projectId,
  open,
  onOpenChange,
}: {
  org: string;
  projectId: string;
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [name, setName] = useState("");
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/projects/{project}/environments", {
          params: { path: { org, project: projectId } },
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

function ProjectSettings() {
  const { org, projectId } = Route.useParams();
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: variables } = useSuspenseQuery(variablesQuery(org, projectId));
  const { data: secrets } = useSuspenseQuery(secretsQuery(org, projectId));
  const { data: environments } = useSuspenseQuery(environmentsQuery(org, projectId));
  const [adding, setAdding] = useState(false);
  const project = projects.find((p) => p.id === projectId);
  const admin = project?.can.includes("values.edit") ?? false;
  const settings = project?.can.includes("project.edit") ?? false;
  const own = environments.filter((e) => e.projectId === projectId);
  const scope = { projectId, environmentId: null };
  if (!project) return null;
  return (
    <>
      <PageHeader
        title={project.name}
        meta={[`${project.counts.checks} ${project.counts.checks === 1 ? "check" : "checks"}`, project.slug]}
        actions={
          <Button variant="outline" asChild>
            <Link to="/$org/settings/tunnels" params={{ org }} search={{ project: project.slug }}>
              <Cable /> Tunnels
            </Link>
          </Button>
        }
        description={
          <>
            Who reaches the project, then the values its checks read as{" "}
            <code className="font-mono type-meta">{"{{NAME}}"}</code> or{" "}
            <code className="font-mono type-meta">process.env.NAME</code>. A check reads each name from its own
            variables first, then its environment, then this project, then the organization.
          </>
        }
      />
      <ProjectAccessCards org={org} project={project} />
      <ValuesCard
        id="project-values"
        org={org}
        title="Project values"
        description="Every check in the project reads these unless its environment sets the same name."
        label="Project values"
        scope={scope}
        variables={variables.filter((v) => atScope(v, scope))}
        secrets={secrets.filter((s) => atScope(s, scope))}
        canEdit={admin}
        empty="No values of its own. Its checks read the organization's."
      />

      <SettingsCard
        id="environments"
        title="Environments"
        description="Staging and production, say: one script monitors both, as one check in each, each with its own values."
        headerActions={
          admin && (
            <Button size="sm" variant="outline" onClick={() => setAdding(true)}>
              <Plus /> Add environment
            </Button>
          )
        }
        list={
          own.length === 0 ? (
            <EmptyState
              icon={Layers}
              title="No environments yet"
              description="Add one to give some checks their own base URL, accounts or keys."
            />
          ) : undefined
        }
        hint={
          own.length > 0
            ? `${own.length} ${own.length === 1 ? "environment" : "environments"}, each with its values below.`
            : undefined
        }
      />
      {own.map((environment) => (
        <EnvironmentCard
          key={environment.id}
          org={org}
          environment={environment}
          variables={variables}
          secrets={secrets}
          admin={admin}
        />
      ))}
      {admin && <AddEnvironmentDialog org={org} projectId={projectId} open={adding} onOpenChange={setAdding} />}

      <VisualSettingsSection org={org} projectId={projectId} admin={settings} />

      <TrustPolicies org={org} projectId={projectId} environments={environments} admin={settings} />
    </>
  );
}
