import { createFileRoute, notFound } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { environmentsQuery, trustPoliciesQuery } from "#/api/queries";
import { PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { PolicyForm, draftOf } from "#/components/app/trust-policies";

export const Route = createFileRoute("/_app/$org/settings/projects/$projectId/trust-policies/$policyId")({
  loader: async ({ context, params }) => {
    const [, data] = await Promise.all([
      context.queryClient.ensureQueryData(environmentsQuery(params.org, params.projectId)),
      context.queryClient.ensureQueryData(trustPoliciesQuery(params.org, params.projectId)),
    ]);
    const policy = data.policies.find((p) => p.id === params.policyId);
    if (!policy) throw notFound();
    return { crumb: policy.name };
  },
  head: ({ loaderData }) => ({ meta: [{ title: `${loaderData?.crumb ?? "Trust policy"} · ferricheck` }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: EditPolicy,
});

function EditPolicy() {
  const { org, projectId, policyId } = Route.useParams();
  const { data: environments } = useSuspenseQuery(environmentsQuery(org, projectId));
  const { data } = useSuspenseQuery(trustPoliciesQuery(org, projectId));
  const policy = data.policies.find((p) => p.id === policyId);
  if (!policy) return null;
  return (
    <>
      <PageHeader title={policy.name} description="A CI trust policy of this project." />
      <PolicyForm
        key={policy.id}
        org={org}
        projectId={projectId}
        environments={environments}
        presets={data.presets}
        grantable={data.grantableScopes}
        policy={policy}
        initial={draftOf(policy)}
      />
    </>
  );
}
