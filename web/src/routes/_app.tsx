import { Outlet, createFileRoute, redirect } from "@tanstack/react-router";
import { ApiError } from "#/api/client";
import { meQuery } from "#/api/queries";

export const Route = createFileRoute("/_app")({
  beforeLoad: async ({ context, location }) => {
    try {
      const me = await context.queryClient.ensureQueryData(meQuery);
      return { me };
    } catch (error) {
      if (error instanceof ApiError && error.status === 401) {
        throw redirect({ to: "/login", search: { redirect: location.href } });
      }
      throw error;
    }
  },
  component: Outlet,
});
