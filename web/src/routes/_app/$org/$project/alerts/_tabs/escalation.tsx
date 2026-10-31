import { createFileRoute, notFound } from "@tanstack/react-router";
import { z } from "zod";
import { channelsQuery, escalationPoliciesQuery, orgQuery, membersQuery, schedulesQuery } from "#/api/queries";
import { PanelSkeleton, tabTitle } from "#/components/app/detail-tabs";
import { EscalationPanel } from "#/components/app/escalation-policies";

export const Route = createFileRoute("/_app/$org/$project/alerts/_tabs/escalation")({
  validateSearch: z.object({ create: z.boolean().optional() }),
  loader: async ({ context, params }) => {
    const organization = await context.queryClient.ensureQueryData(orgQuery(params.org));
    if (!organization.can.includes("alerts.read")) throw notFound();
    await Promise.all([
      context.queryClient.ensureQueryData(channelsQuery(params.org)),
      context.queryClient.ensureQueryData(schedulesQuery(params.org)),
      context.queryClient.ensureQueryData(membersQuery(params.org)),
      context.queryClient.ensureQueryData(escalationPoliciesQuery(params.org)),
    ]);
  },
  head: ({ matches }) => ({ meta: [{ title: tabTitle(matches, "Escalation policies") }] }),
  pendingComponent: () => <PanelSkeleton />,
  component: Escalation,
});

function Escalation() {
  const { org, project } = Route.useParams();
  return <EscalationPanel org={org} project={project} />;
}
