import { createFileRoute, notFound } from "@tanstack/react-router";
import { suiteQuery } from "#/api/queries";
import { NotFound } from "#/components/app/route-states";
import { SectionPage } from "#/components/app/section-page";
import { inProject } from "#/lib/moved";
import { sectionEntry } from "#/lib/navigation";

const ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export const Route = createFileRoute("/_app/$org/$project/suites/$suiteId")({
  loader: async ({ context, params, location }) => {
    // A suite is named by its id, so anything else here is a tab Suites lacks.
    if (!ID.test(params.suiteId)) throw notFound();
    const suite = await inProject(context, location, params, { kind: "suite", id: params.suiteId }, () =>
      context.queryClient.ensureQueryData(suiteQuery(params.org, params.project, params.suiteId)),
    );
    return { crumb: suite.name };
  },
  // A segment under Suites that is no suite, a tab the section lacks among
  // them, is not found under the section's own header.
  notFoundComponent: SuiteNotFound,
});

function SuiteNotFound() {
  const { org, project } = Route.useParams();
  return (
    <SectionPage
      entry={sectionEntry("suites")}
      org={org}
      project={project}
      description="Test suites run from CI with ferricheck run, spread across your locations' runners."
    >
      <NotFound />
    </SectionPage>
  );
}
