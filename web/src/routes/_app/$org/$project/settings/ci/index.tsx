import { createFileRoute } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { environmentsQuery, projectsQuery, trustPoliciesQuery } from "#/api/queries";
import { PageHeader } from "#/components/app/page";
import { PageSkeleton } from "#/components/app/skeletons";
import { TrustPolicies } from "#/components/app/trust-policies";

export const Route = createFileRoute("/_app/$org/$project/settings/ci/")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(environmentsQuery(params.org, params.project)),
      context.queryClient.ensureQueryData(trustPoliciesQuery(params.org, params.project)),
    ]),
  head: () => ({ meta: [{ title: "CI · ferricheck" }] }),
  pendingComponent: () => <PageSkeleton template="settings" />,
  component: Ci,
});

function Ci() {
  const { org, project } = Route.useParams();
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  const { data: environments } = useSuspenseQuery(environmentsQuery(org, project));
  const admin = projects.find((p) => p.slug === project)?.can.includes("project.edit") ?? false;
  return (
    <>
      <PageHeader
        title="CI"
        description={
          <>
            How pipelines reach the project without an API key: <code className="font-mono type-meta">ferricheck</code>{" "}
            in a CI job exchanges its provider's id token under a trust policy.
          </>
        }
      />
      <TrustPolicies org={org} project={project} environments={environments} admin={admin} />
    </>
  );
}
