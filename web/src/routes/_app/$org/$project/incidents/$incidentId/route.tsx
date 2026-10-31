import { createFileRoute, notFound } from "@tanstack/react-router";
import { ApiError } from "#/api/client";
import { incidentQuery } from "#/api/queries";
import { NotFound } from "#/components/app/route-states";
import { SectionPage } from "#/components/app/section-page";
import { incidentRef } from "#/lib/incidents";
import { inProject } from "#/lib/moved";
import { sectionEntry } from "#/lib/navigation";

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export const Route = createFileRoute("/_app/$org/$project/incidents/$incidentId")({
  loader: async ({ context, params, location }) => {
    // Something that is no incident's id (an unknown tab of the section) is
    // not found under the section's header, as any section's unknown tab is.
    if (!UUID.test(params.incidentId)) throw notFound();
    try {
      const incident = await inProject(context, location, params, { kind: "incident", id: params.incidentId }, () =>
        context.queryClient.ensureQueryData(incidentQuery(params.org, params.project, params.incidentId)),
      );
      return { crumb: `${incidentRef(incident)} ${incident.title}` };
    } catch (error) {
      if (error instanceof ApiError && error.status === 404) throw notFound();
      throw error;
    }
  },
  notFoundComponent: Missing,
});

function Missing() {
  const { org, project } = Route.useParams();
  return (
    <SectionPage entry={sectionEntry("incidents")} org={org} project={project} description="">
      <NotFound />
    </SectionPage>
  );
}
