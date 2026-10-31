import { createFileRoute, notFound, redirect } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { orgQuery, projectsQuery } from "#/api/queries";
import { AuthHeader } from "#/components/app/auth-header";
import { Brand } from "#/components/app/brand";
import { NewProjectForm } from "#/components/app/new-project";

/**
 * The second step of onboarding: the organization's first project, by a
 * real name, since it is in every URL and deploy file from now on.
 */
export const Route = createFileRoute("/_app/onboarding/$org")({
  beforeLoad: ({ context, params }) => {
    if (!context.me.organizations.some((o) => o.slug === params.org)) throw notFound();
  },
  loader: async ({ context, params }) => {
    const [projects] = await Promise.all([
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
    ]);
    if (projects.length > 0) throw redirect({ to: "/$org", params: { org: params.org } });
  },
  head: () => ({ meta: [{ title: "Name your first project · ferricheck" }] }),
  component: FirstProject,
});

function FirstProject() {
  const { org } = Route.useParams();
  const { data: organization } = useSuspenseQuery(orgQuery(org));
  return (
    <div className="flex min-h-svh flex-col gap-4 p-6 md:p-10">
      <Brand className="text-lg" />
      <main className="flex flex-1 justify-center py-8 md:pt-[14vh]">
        <div className="flex w-full max-w-sm flex-col gap-6">
          <AuthHeader
            title="What are you monitoring first?"
            description={`A project holds one product's or team's checks in ${organization.name}. Its slug is in every URL and deploy file.`}
          />
          <NewProjectForm
            org={org}
            orgName={organization.name}
            fields="name"
            submitLabel="Create project"
            footer={<span className="type-meta text-faint">Step 2 of 2</span>}
          />
        </div>
      </main>
    </div>
  );
}
