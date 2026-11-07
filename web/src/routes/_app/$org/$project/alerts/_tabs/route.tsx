import { Outlet, createFileRoute } from "@tanstack/react-router";
import { DocsLink } from "#/components/app/docs-link";
import { SectionPage } from "#/components/app/section-page";
import { sectionEntry } from "#/lib/navigation";

export const Route = createFileRoute("/_app/$org/$project/alerts/_tabs")({
  component: Alerts,
});

function Alerts() {
  const { org, project } = Route.useParams();
  return (
    <SectionPage
      entry={sectionEntry("alerts")}
      org={org}
      project={project}
      description={
        <>
          How people hear about incidents: routes choose which go where, channels are where they are announced,
          escalation policies page people in turn until someone responds, and schedules say who is on call.{" "}
          <DocsLink to="/docs/respond/alerts">How alerts work</DocsLink>.
        </>
      }
    >
      <Outlet />
    </SectionPage>
  );
}
