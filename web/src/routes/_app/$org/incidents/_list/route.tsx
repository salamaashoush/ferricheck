import { Outlet, createFileRoute } from "@tanstack/react-router";
import { SectionPage } from "#/components/app/section-page";
import { sectionEntry } from "#/lib/navigation";

export const Route = createFileRoute("/_app/$org/incidents/_list")({
  component: Incidents,
});

function Incidents() {
  const { org } = Route.useParams();
  return (
    <SectionPage
      entry={sectionEntry("incidents")}
      org={org}
      project={null}
      description={"Every project's incidents you can see, and what the team said it would change after them."}
    >
      <Outlet />
    </SectionPage>
  );
}
