import { Outlet, createFileRoute } from "@tanstack/react-router";
import { DocsLink } from "#/components/app/docs-link";
import { SectionPage } from "#/components/app/section-page";
import { sectionEntry } from "#/lib/navigation";

// The section's tabs, beside the session pages it holds.
export const Route = createFileRoute("/_app/$org/$project/sessions/_section")({
  component: Sessions,
});

function Sessions() {
  const { org, project } = Route.useParams();
  return (
    <SectionPage
      entry={sectionEntry("sessions")}
      org={org}
      project={project}
      description={
        <>
          Browsers on your runners for someone elsewhere to drive: you, a CI suite or an agent, and the profiles that
          keep them signed in. <DocsLink to="/docs/monitor/browser-sessions">How sessions work</DocsLink>.
        </>
      }
    >
      <Outlet />
    </SectionPage>
  );
}
