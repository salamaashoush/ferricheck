import { Link, createFileRoute, notFound } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Cable, Layers, Plus, Trash2 } from "lucide-react";
import { api, unwrap } from "#/api/client";
import type { Schemas } from "#/api/client";
import {
  environmentsQuery,
  keys,
  orgQuery,
  projectsQuery,
  secretsQuery,
  trustPoliciesQuery,
  variablesQuery,
  visualSettingsQuery,
} from "#/api/queries";
import { ValuesTable, atScope } from "#/components/app/config-values";
import { Confirm } from "#/components/app/confirm";
import { EmptyState } from "#/components/app/empty-state";
import { FormSection } from "#/components/app/form";
import { Narrow, PageHeader, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { TrustPolicies } from "#/components/app/trust-policies";
import { VisualSettingsSection } from "#/components/app/visual/settings";
import { useAction } from "#/hooks/use-action";
import { Button } from "#/components/ui/button";
import { Field, FieldDescription, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { ActionError } from "#/components/app/inline-alert";

export const Route = createFileRoute("/_app/$org/settings/projects/$projectId")({
  loader: async ({ context, params }) => {
    const [projects] = await Promise.all([
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
      context.queryClient.ensureQueryData(variablesQuery(params.org)),
      context.queryClient.ensureQueryData(secretsQuery(params.org)),
      context.queryClient.ensureQueryData(environmentsQuery(params.org)),
      context.queryClient.ensureQueryData(trustPoliciesQuery(params.org, params.projectId)),
      context.queryClient.ensureQueryData(visualSettingsQuery(params.org, params.projectId)),
    ]);
    const project = projects.find((p) => p.id === params.projectId);
    if (!project) throw notFound();
    return { crumb: project.name };
  },
  head: ({ loaderData }) => ({ meta: [{ title: `${loaderData?.crumb ?? "Project"} · ferricheck` }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: ProjectSettings,
});

/** Lowercase letters, digits, dashes and underscores, as `deploy --environment` names it. */
function environmentName(text: string) {
  return text.toLowerCase().replace(/[^a-z0-9_-]/g, "-");
}

function ProjectSettings() {
  const { org, projectId } = Route.useParams();
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: variables } = useSuspenseQuery(variablesQuery(org));
  const { data: secrets } = useSuspenseQuery(secretsQuery(org));
  const { data: environments } = useSuspenseQuery(environmentsQuery(org));
  const [name, setName] = useState("");
  const project = projects.find((p) => p.id === projectId);
  const admin = !organization.restricted && (organization.role === "owner" || organization.role === "admin");
  const own = environments.filter((e) => e.projectId === projectId);
  const scope = { projectId, environmentId: null };
  const create = useAction(
    () =>
      unwrap(
        api.POST("/api/v1/orgs/{org}/environments", {
          params: { path: { org } },
          body: { projectId, name },
        }),
      ),
    {
      success: (environment) => `Environment ${environment.name} created`,
      invalidates: [[...keys.org(org), "environments"]],
      onSuccess: () => setName(""),
      inline: true,
    },
  );
  if (!project) return null;
  return (
    <Narrow>
      <PageHeader
        title={project.name}
        meta={[`${project.checks} ${project.checks === 1 ? "check" : "checks"}`, project.slug]}
        actions={
          <Button variant="outline" asChild>
            <Link to="/$org/settings/tunnels" params={{ org }} search={{ project: projectId }}>
              <Cable /> Tunnels
            </Link>
          </Button>
        }
        description={
          <>
            The values this project's checks read as <code className="font-mono type-meta">{"{{NAME}}"}</code> or{" "}
            <code className="font-mono type-meta">process.env.NAME</code>. A check reads each name from its own
            variables first, then its environment, then this project, then the organization.
          </>
        }
      />
      <Section
        id="project-values"
        title="Project values"
        description={
          admin
            ? "Every check in the project reads these unless its environment sets the same name."
            : "Only owners and admins can change these."
        }
      >
        <ValuesTable
          org={org}
          label="Project values"
          scope={scope}
          variables={variables.filter((v) => atScope(v, scope))}
          secrets={secrets.filter((s) => atScope(s, scope))}
          canEdit={admin}
          empty="No values of its own. Its checks read the organization's."
        />
      </Section>

      {admin && (
        <form
          method="post"
          className="mt-8"
          onSubmit={(event) => {
            event.preventDefault();
            if (name.trim()) create.mutate(undefined);
          }}
        >
          <FormSection
            title="Add an environment"
            description="Staging and production, say: one script monitors both, as one check in each, each with its own values."
            actions={
              <Button type="submit" size="sm" disabled={!name.trim() || create.isPending}>
                <Plus /> Add environment
              </Button>
            }
          >
            <ActionError action={create} title="Environment not added" />
            <Field>
              <FieldLabel htmlFor="environment-name">Name</FieldLabel>
              <Input
                id="environment-name"
                placeholder="staging"
                value={name}
                onChange={(e) => setName(environmentName(e.target.value))}
                className="w-56 font-mono"
              />
              <FieldDescription>
                What <code>ferricheck deploy --environment</code> and the check form call it.
              </FieldDescription>
            </Field>
          </FormSection>
        </form>
      )}

      {own.length === 0 ? (
        <Section id="environments" title="Environments">
          <div className="rounded-lg border bg-card">
            <EmptyState
              icon={Layers}
              title="No environments yet"
              description="Add one to give some checks their own base URL, accounts or keys."
            />
          </div>
        </Section>
      ) : (
        own.map((environment) => (
          <EnvironmentSection
            key={environment.id}
            org={org}
            environment={environment}
            variables={variables}
            secrets={secrets}
            admin={admin}
          />
        ))
      )}

      <VisualSettingsSection org={org} projectId={projectId} admin={admin} />

      <TrustPolicies org={org} projectId={projectId} environments={environments} admin={admin} />
    </Narrow>
  );
}

function EnvironmentSection({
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
  const [name, setName] = useState(environment.name);
  const scope = { projectId: environment.projectId, environmentId: environment.id };
  const invalidates = [[...keys.org(org), "environments"]];
  const rename = useAction(
    () =>
      unwrap(
        api.PATCH("/api/v1/orgs/{org}/environments/{id}", {
          params: { path: { org, id: environment.id } },
          body: { name },
        }),
      ),
    { success: "Environment renamed", invalidates, onSuccess: () => setRenaming(false), inline: true },
  );
  const remove = useAction(
    () =>
      unwrap(
        api.DELETE("/api/v1/orgs/{org}/environments/{id}", {
          params: { path: { org, id: environment.id } },
        }),
      ),
    {
      success: `Environment ${environment.name} deleted`,
      invalidates: [...invalidates, [...keys.org(org), "variables"], [...keys.org(org), "secrets"]],
    },
  );
  const checks = `${environment.checks} ${environment.checks === 1 ? "check runs" : "checks run"} in it.`;
  return (
    <Section
      id={`environment-${environment.id}`}
      title={
        renaming ? (
          <form
            method="post"
            className="flex flex-wrap items-center gap-2"
            onSubmit={(event) => {
              event.preventDefault();
              if (name.trim()) rename.mutate(undefined);
            }}
          >
            <ActionError action={rename} title="Not renamed" className="w-full" />
            <Input
              autoFocus
              aria-label={`New name for ${environment.name}`}
              value={name}
              onChange={(e) => setName(environmentName(e.target.value))}
              className="h-8 w-48 font-mono"
            />
            <Button type="button" variant="ghost" size="sm" onClick={() => setRenaming(false)}>
              Cancel
            </Button>
            <Button type="submit" size="sm" disabled={!name.trim() || rename.isPending}>
              Save
            </Button>
          </form>
        ) : (
          <span className="font-mono">{environment.name}</span>
        )
      }
      description={`${checks} Its values override the project's for those checks.`}
      actions={
        admin &&
        !renaming && (
          <>
            <Button
              variant="outline"
              size="sm"
              onClick={() => {
                setName(environment.name);
                rename.reset();
                setRenaming(true);
              }}
            >
              Rename
            </Button>
            <Confirm
              title={`Delete ${environment.name}?`}
              description="Its variables and secrets are deleted with it. An environment checks still run in cannot be deleted; move them first."
              action="Delete environment"
              onConfirm={() => remove.mutate(undefined)}
            >
              <Button variant="ghost" size="icon-sm" aria-label={`Delete ${environment.name}`}>
                <Trash2 />
              </Button>
            </Confirm>
          </>
        )
      }
    >
      <ValuesTable
        org={org}
        label={`Values of ${environment.name}`}
        scope={scope}
        variables={variables.filter((v) => atScope(v, scope))}
        secrets={secrets.filter((s) => atScope(s, scope))}
        canEdit={admin}
        empty="No values of its own. Its checks read the project's."
      />
    </Section>
  );
}
