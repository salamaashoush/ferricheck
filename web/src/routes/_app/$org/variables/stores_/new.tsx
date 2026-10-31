import { createFileRoute } from "@tanstack/react-router";
import { projectsQuery, tunnelsQuery } from "#/api/queries";
import { FormPage } from "#/components/app/form-page";
import { StoreForm } from "#/components/app/secret-store-form";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/variables/stores_/new")({
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(tunnelsQuery(params.org, null)),
    ]),
  staticData: { crumb: "New secret store" },
  pendingComponent: () => <PageSkeleton template="form" />,
  component: NewStore,
});

function NewStore() {
  const { org } = Route.useParams();
  return (
    <FormPage
      title="New secret store"
      description="Secrets can then name a value in it rather than hold one. ferricheck reads it when a run needs it and never keeps it."
    >
      <StoreForm org={org} />
    </FormPage>
  );
}
