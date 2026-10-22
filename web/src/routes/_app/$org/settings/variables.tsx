import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { orgQuery, variablesQuery } from "#/api/queries";
import { ValuesTable, atScope } from "#/components/app/config-values";
import { Narrow, PageHeader, Section } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/settings/variables")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(variablesQuery(params.org)),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
    ]),
  staticData: { crumb: "Variables" },
  head: () => ({ meta: [{ title: "Variables · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Variables,
});

const ORGANIZATION = { projectId: null, environmentId: null };

function Variables() {
  const { org } = Route.useParams();
  const { data: variables } = useSuspenseQuery(variablesQuery(org));
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  const admin = !organization.restricted && (organization.role === "owner" || organization.role === "admin");
  return (
    <Narrow>
      <PageHeader
        title="Variables"
        description={
          <>
            Values every project's checks read as <code className="font-mono type-meta">{"{{NAME}}"}</code> or{" "}
            <code className="font-mono type-meta">process.env.NAME</code>, shown in clear and never redacted, so keep
            credentials in secrets. A project, one of its environments or a check can set its own value of the same
            name; those live on each project's settings page.
          </>
        }
      />
      <Section
        id="variables"
        title="Organization variables"
        description={admin ? undefined : "Only owners and admins can change these."}
      >
        <ValuesTable
          org={org}
          label="Organization variables"
          scope={ORGANIZATION}
          variables={variables.filter((v) => atScope(v, ORGANIZATION))}
          canEdit={admin}
          empty="No variables yet. Add a base URL or a test account's name to share it across checks."
        />
      </Section>
    </Narrow>
  );
}
