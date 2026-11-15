import { Outlet, createFileRoute } from "@tanstack/react-router";
import { DocsLink } from "#/components/app/docs-link";
import { SectionPage } from "#/components/app/section-page";
import { sectionEntry } from "#/lib/navigation";

export const Route = createFileRoute("/_app/$org/sessions/_section")({
  component: Sessions,
});

function Sessions() {
  const { org } = Route.useParams();
  return (
    <SectionPage
      entry={sectionEntry("sessions")}
      org={org}
      project={null}
      description={
        <>
          Every project's browser sessions and profiles you can see. Each opens in its project.{" "}
          <DocsLink to="/docs/monitor/browser-sessions">How sessions work</DocsLink>.
        </>
      }
    >
      <Outlet />
    </SectionPage>
  );
}
