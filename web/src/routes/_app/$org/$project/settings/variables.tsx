import { Link, createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { orgQuery, projectsQuery, secretsQuery, variablesQuery } from "#/api/queries";
import { ValuesCard, atScope } from "#/components/app/config-values";
import { PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/$project/settings/variables")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(variablesQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(secretsQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(variablesQuery(params.org, null)),
      context.queryClient.ensureQueryData(secretsQuery(params.org, null)),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
    ]),
  staticData: { crumb: "Variables and secrets" },
  head: () => ({ meta: [{ title: "Variables and secrets · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Values,
});

const SHARED = { projectId: null, environmentId: null };

function Values() {
  const { org, project: slug } = Route.useParams();
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const { data: variables } = useSuspenseQuery(variablesQuery(org, slug));
  const { data: secrets } = useSuspenseQuery(secretsQuery(org, slug));
  const { data: sharedVariables } = useSuspenseQuery(variablesQuery(org, null));
  const { data: sharedSecrets } = useSuspenseQuery(secretsQuery(org, null));
  const project = projects.find((p) => p.slug === slug);
  if (!project) return null;
  const scope = { projectId: project.id, environmentId: null };
  const own = {
    variables: variables.filter((v) => atScope(v, scope)),
    secrets: secrets.filter((s) => atScope(s, scope)),
  };
  const overridden = new Set([...own.variables, ...own.secrets].map((value) => value.name));
  return (
    <>
      <PageHeader
        title="Variables and secrets"
        description={
          <>
            Values the project's checks read as <code className="font-mono type-meta">{"{{NAME}}"}</code> or{" "}
            <code className="font-mono type-meta">process.env.NAME</code>. A check reads each name from its own
            variables first, then its{" "}
            <Link
              to="/$org/$project/settings/environments"
              params={{ org, project: slug }}
              className="text-link hover:underline"
            >
              environment
            </Link>
            , then this project, then {organization.name}.
          </>
        }
      />
      <ValuesCard
        id="project-values"
        org={org}
        title="Project values"
        description="Every check in the project reads these unless its environment sets the same name."
        label="Project values"
        scope={scope}
        variables={own.variables}
        secrets={own.secrets}
        canEdit={project.can.includes("values.edit")}
        readOnlyHint="Only the project's admins can change these."
        empty="No values of its own. Its checks read the organization's."
      />
      <ValuesCard
        id="shared-values"
        org={org}
        title={`Shared by ${organization.name}`}
        description="Every project's checks read these. Where the project sets the same name, its checks read the project's."
        label={`Values shared by ${organization.name}`}
        scope={SHARED}
        variables={sharedVariables.filter((v) => atScope(v, SHARED))}
        secrets={sharedSecrets.filter((s) => atScope(s, SHARED))}
        canEdit={false}
        overridden={overridden}
        readOnlyHint={
          <>
            Read-only here. Change them in{" "}
            <Link to="/$org/settings/variables" params={{ org }} className="text-link hover:underline">
              organization settings
            </Link>
            .
          </>
        }
        empty="The organization shares no values."
      />
    </>
  );
}
