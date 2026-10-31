import { Outlet, createFileRoute, notFound } from "@tanstack/react-router";
import { orgQuery, scheduleQuery } from "#/api/queries";

export const Route = createFileRoute("/_app/$org/alerts/on-call/$scheduleId")({
  loader: async ({ context, params }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if (!organization.can.includes("alerts.read")) throw notFound();
    const schedule = await context.queryClient.ensureQueryData(scheduleQuery(params.org, params.scheduleId));
    return { crumb: schedule.name };
  },
  component: Outlet,
});
