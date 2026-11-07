import { Outlet, createFileRoute } from "@tanstack/react-router";
import { DocsLink } from "#/components/app/docs-link";
import { SectionPage } from "#/components/app/section-page";
import { sectionEntry } from "#/lib/navigation";

export const Route = createFileRoute("/_app/$org/suites")({
  staticData: { crumb: "Suites", section: "suites" },
  component: Suites,
});

function Suites() {
  const { org } = Route.useParams();
  return (
    <SectionPage
      entry={sectionEntry("suites")}
      org={org}
      project={null}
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
