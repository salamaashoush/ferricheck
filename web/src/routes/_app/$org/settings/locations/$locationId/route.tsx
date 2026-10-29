import { Outlet, createFileRoute } from "@tanstack/react-router";
import { locationQuery, orgQuery } from "#/api/queries";

export const Route = createFileRoute("/_app/$org/settings/locations/$locationId")({
  loader: async ({ context, params }) => {
    const [location] = await Promise.all([
      context.queryClient.ensureQueryData(locationQuery(params.org, params.locationId)),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
    ]);
    return { crumb: location.name };
  },
  component: Outlet,
});
