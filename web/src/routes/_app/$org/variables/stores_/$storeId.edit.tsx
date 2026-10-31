import { createFileRoute, notFound } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { projectsQuery, tunnelsQuery } from "#/api/queries";
import { FormPage } from "#/components/app/form-page";
import { StoreForm } from "#/components/app/secret-store-form";
import { PROVIDER, secretStoresQuery } from "#/components/app/secret-stores";
import { PageSkeleton } from "#/components/app/skeletons";

export const Route = createFileRoute("/_app/$org/variables/stores_/$storeId/edit")({
  loader: async ({ context, params }) => {
    const [stores] = await Promise.all([
      context.queryClient.ensureQueryData(secretStoresQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
      context.queryClient.ensureQueryData(tunnelsQuery(params.org, null)),
    ]);
    const store = stores.find((s) => s.id === params.storeId);
    if (!store) throw notFound();
    return { crumb: store.name };
  },
  pendingComponent: () => <PageSkeleton template="form" />,
  component: EditStore,
});

function EditStore() {
  const { org, storeId } = Route.useParams();
  const { data: stores } = useSuspenseQuery(secretStoresQuery(org));
  const store = stores.find((s) => s.id === storeId);
  if (!store) return null;
  return (
    <FormPage title={store.name} description={`A ${PROVIDER[store.config.provider]} store secrets read from.`}>
      <StoreForm key={store.id} org={org} store={store} />
    </FormPage>
  );
}
