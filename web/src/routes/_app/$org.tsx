import { Outlet, createFileRoute, notFound, useParams } from "@tanstack/react-router";
import { useSuspenseQuery } from "@tanstack/react-query";
import { ApiError } from "#/api/client";
import { orgQuery, projectsQuery } from "#/api/queries";
import { AppShell } from "#/components/app/shell";
import { findProject } from "#/lib/projects";
import { cookie } from "#/lib/session";
import { titleOf } from "#/lib/trail";

const ORG_SLUG = /^[a-z0-9][a-z0-9-]*$/;

export const Route = createFileRoute("/_app/$org")({
  beforeLoad: ({ context, params }) => {
    // A slug is lowercase letters, digits and dashes; a path like a
    // browser's own /.well-known request names no organization, and is
    // not asked about.
    if (!ORG_SLUG.test(params.org)) throw notFound();
    const membership = context.me.organizations.find((o) => o.slug === params.org);
    // The organization's allowlist refuses where this person is: the API
    // tells them its name and nothing else, and the page says so.
    if (!membership && context.me.refusedOrganizations.some((o) => o.slug === params.org))
      throw new ApiError(403, "forbidden", "this organization admits requests only from its allowed networks");
    if (!membership && !context.me.user.isStaff) throw notFound();
    // The sidebar keeps its collapsed state in a cookie; reading it while
    // rendering on the server keeps a collapsed sidebar from opening and
    // closing again as the page hydrates.
    return { sidebarOpen: cookie("sidebar_state") !== "false" };
  },
  // Every page reads the caller's rights from these.
  loader: ({ context, params }) =>
    Promise.all([
      context.queryClient.ensureQueryData(orgQuery(params.org)),
      context.queryClient.ensureQueryData(projectsQuery(params.org)),
    ]),
  // One title for every page below, from the same trail as the top bar.
  head: ({ matches }) => ({ meta: [{ title: titleOf(matches) }] }),
  component: OrgLayout,
});

/** The project the page is in, by the path; organization pages are in none. */
function useCurrentProject(org: string) {
  const slug = useParams({ strict: false, select: (params) => params.project });
  const { data: projects } = useSuspenseQuery(projectsQuery(org));
  return findProject(projects, slug);
}

function OrgLayout() {
  const { org } = Route.useParams();
  const { me, sidebarOpen } = Route.useRouteContext();
  const project = useCurrentProject(org);
  return (
    <AppShell me={me} org={org} project={project} sidebarOpen={sidebarOpen}>
      <Outlet />
    </AppShell>
  );
}
