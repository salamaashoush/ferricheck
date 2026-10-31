import { Outlet, createFileRoute } from "@tanstack/react-router";
import { orgQuery, projectsQuery, tunnelQuery } from "#/api/queries";
import { inProject } from "#/lib/moved";

export const Route = createFileRoute("/_app/$org/$project/settings/tunnels/$tunnelId")({
  loader: async ({ context, params, location }) => {
    const [tunnel] = await Promise.all([
      inProject(context, location, params, { kind: "tunnel", id: params.tunnelId }, () =>
        context.queryClient.ensureQueryData(tunnelQuery(params.org, params.project, params.tunnelId)),
      ),
      context.queryClient.ensureQueryData(orgQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
    ]);
    return { crumb: tunnel.name };
  },
  component: Outlet,
});
