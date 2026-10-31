import { Outlet, createFileRoute } from "@tanstack/react-router";
import { SectionPage } from "#/components/app/section-page";
import { sectionEntry } from "#/lib/navigation";

export const Route = createFileRoute("/_app/$org/$project/incidents/_list")({
  component: Incidents,
});

function Incidents() {
  const { org, project } = Route.useParams();
  return (
    <SectionPage
      entry={sectionEntry("incidents")}
      org={org}
      project={project}
      description={
        "Opened when a check crosses its failure threshold, or by hand; resolved when it recovers. Follow-ups are what the team said it would change."
      }
    >
      <Outlet />
    </SectionPage>
  );
}
