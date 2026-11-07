import { Outlet, createFileRoute } from "@tanstack/react-router";
import { DocsLink } from "#/components/app/docs-link";
import { SectionPage } from "#/components/app/section-page";
import { sectionEntry } from "#/lib/navigation";

export const Route = createFileRoute("/_app/$org/variables/_tabs")({
  component: Variables,
});

function Variables() {
  const { org } = Route.useParams();
  return (
    <SectionPage
      entry={sectionEntry("variables")}
      org={org}
      project={null}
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
