import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { environmentsQuery, trustPoliciesQuery } from "#/api/queries";
import { PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { PolicyForm, starting } from "#/components/app/trust-policies";

export const Route = createFileRoute("/_app/$org/settings/projects/$projectId/trust-policies/new")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(environmentsQuery(params.org, params.projectId)),
      context.queryClient.ensureQueryData(trustPoliciesQuery(params.org, params.projectId)),
    ]),
  staticData: { crumb: "New trust policy" },
  head: () => ({ meta: [{ title: "New trust policy · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: NewPolicy,
});

function NewPolicy() {
  const { org, projectId } = Route.useParams();
  const { data: environments } = useSuspenseQuery(environmentsQuery(org, projectId));
  const { data } = useSuspenseQuery(trustPoliciesQuery(org, projectId));
  return (
    <>
      <PageHeader
        title="New trust policy"
        description="Let CI jobs exchange their provider's id token for a short-lived token in this project, so no API key sits in CI."
      />
      <PolicyForm
        org={org}
        projectId={projectId}
        environments={environments}
        presets={data.presets}
        grantable={data.grantableScopes}
        initial={{
          name: "",
          provider: "github",
          issuer: "",
          audience: data.defaultAudience,
          conditions: starting("github"),
          scopes: ["suites:run"],
          environmentIds: [],
          enabled: true,
        }}
      />
    </>
  );
}
