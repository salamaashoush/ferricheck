import { Outlet, createFileRoute } from "@tanstack/react-router";
import { DocsLink } from "#/components/app/docs-link";
import { SectionPage } from "#/components/app/section-page";
import { sectionEntry } from "#/lib/navigation";

export const Route = createFileRoute("/_app/$org/$project/variables")({
  staticData: { crumb: "Variables", section: "variables" },
  component: Variables,
});

function Variables() {
  const { org, project } = Route.useParams();
  return (
    <SectionPage
      entry={sectionEntry("variables")}
      org={org}
      project={project}
      description={
        <>
          What checks and suites read: variables and secrets by name, the environments that give some checks their own
          values, and the files browser checks start from.{" "}
          <DocsLink to="/docs/monitor/variables">How values are read</DocsLink>.
        </>
      }
    >
      <Outlet />
    </SectionPage>
  );
}
