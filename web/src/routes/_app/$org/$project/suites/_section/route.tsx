import { Outlet, createFileRoute } from "@tanstack/react-router";
import { DocsLink } from "#/components/app/docs-link";
import { SectionPage } from "#/components/app/section-page";
import { sectionEntry } from "#/lib/navigation";

// The section's tabs, beside the suites, runs and setup pages it holds.
export const Route = createFileRoute("/_app/$org/$project/suites/_section")({
  component: Suites,
});

function Suites() {
  const { org, project } = Route.useParams();
  return (
    <SectionPage
      entry={sectionEntry("suites")}
      org={org}
      project={project}
      description={
        <>
          Test suites run from CI with ferricheck run, spread across your locations' runners.{" "}
          <DocsLink to="/docs/automate/test-suites">How suites run</DocsLink>.
        </>
      }
    >
      <Outlet />
    </SectionPage>
  );
}
