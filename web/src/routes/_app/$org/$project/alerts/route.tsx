import { Outlet, createFileRoute } from "@tanstack/react-router";
import { SectionPage } from "#/components/app/section-page";
import { sectionEntry } from "#/lib/navigation";

export const Route = createFileRoute("/_app/$org/$project/alerts")({
  staticData: { crumb: "Alerts", section: "alerts" },
  component: Alerts,
});

function Alerts() {
  const { org, project } = Route.useParams();
  return (
    <SectionPage
      entry={sectionEntry("alerts")}
      org={org}
      project={project}
      description="How people hear about incidents: routes choose which go where, channels are where they are announced, and escalation policies page a second line when nobody responds."
    >
      <Outlet />
    </SectionPage>
  );
}
