import { createFileRoute } from "@tanstack/react-router";
import { incidentQuery } from "#/api/queries";
import { incidentRef } from "#/lib/incidents";
import { inProject } from "#/lib/moved";

export const Route = createFileRoute("/_app/$org/$project/incidents/$incidentId")({
  loader: async ({ context, params, location }) => {
    const incident = await inProject(context, location, params, { kind: "incident", id: params.incidentId }, () =>
      context.queryClient.ensureQueryData(incidentQuery(params.org, params.project, params.incidentId)),
    );
    return { crumb: `${incidentRef(incident)} ${incident.title}` };
  },
});
